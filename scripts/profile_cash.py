"""在 Linux 上测量导入全程用时、阶段日志到达时间和峰值常驻内存。

转换和渲染可能在逐行读取中完成。各阶段时间从同一起点累计，不能相加。
生成合成文件、清点笔数和逐块对照字节都放在计时之外。
"""
import argparse
import os
from pathlib import Path
import re
from statistics import median
from subprocess import PIPE, Popen
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
from zipfile import ZipFile, ZIP_DEFLATED


def workbook(path, count):
    """逐行生成真实 XLSX 结构，混用共享字符串、数字和空列，不在内存保留整张表。"""
    ns = "http://schemas.openxmlformats.org"
    main = f"{ns}/spreadsheetml/2006/main"
    rel = f"{ns}/officeDocument/2006/relationships"

    def relationships(*items):
        """给压缩包内的部件分配关系编号，让工作簿能定位工作表和共享字符串表。"""
        return (f'<Relationships xmlns="{ns}/package/2006/relationships">' +
                ''.join(f'<Relationship Id="rId{i}" Type="{rel}/{kind}" Target="{target}"/>'
                        for i, (kind, target) in enumerate(items, 1)) + '</Relationships>')

    with ZipFile(path, "w", ZIP_DEFLATED) as book:
        types = "application/vnd.openxmlformats-officedocument.spreadsheetml"
        book.writestr("[Content_Types].xml", f'<Types xmlns="{ns}/package/2006/content-types">'
                      '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>'
                      f'<Override PartName="/xl/workbook.xml" ContentType="{types}.sheet.main+xml"/>'
                      f'<Override PartName="/xl/sharedStrings.xml" ContentType="{types}.sharedStrings+xml"/>'
                      f'<Override PartName="/xl/worksheets/sheet1.xml" ContentType="{types}.worksheet+xml"/></Types>')
        book.writestr("_rels/.rels", relationships(("officeDocument", "xl/workbook.xml")))
        book.writestr("xl/_rels/workbook.xml.rels", relationships(
            ("worksheet", "worksheets/sheet1.xml"), ("sharedStrings", "sharedStrings.xml")))
        book.writestr("xl/workbook.xml", f'<workbook xmlns="{main}" xmlns:r="{rel}">'
                      '<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>')
        labels = ["day", "value", "shop", "2026-02-01", "shop-12345"]
        book.writestr("xl/sharedStrings.xml", f'<sst xmlns="{main}">' +
                      ''.join(f'<si><t>{s}</t></si>' for s in labels) + '</sst>')
        with book.open("xl/worksheets/sheet1.xml", "w") as sheet:
            sheet.write((f'<worksheet xmlns="{main}"><dimension ref="B3:Q{count+3}"/><sheetData>'
                         '<row r="3"><c r="B3" t="s"><v>0</v></c><c r="D3" t="s"><v>1</v></c>'
                         '<c r="Q3" t="s"><v>2</v></c></row>').encode())
            for i in range(4, count + 4):
                sheet.write((f'<row r="{i}"><c r="B{i}" t="s"><v>3</v></c><c r="D{i}"><v>30.10</v></c>'
                             f'<c r="Q{i}" t="s"><v>4</v></c></row>').encode())
            sheet.write(b'</sheetData></worksheet>')


def measure(binary, work, provider, source, output):
    """启动一个导入进程，收集阶段耗时和峰值。出现未匹配持仓时该轮数据无效。"""
    output.unlink(missing_ok=True)
    wrapper = [args.rss_helper.resolve()] if args.rss_helper else []
    start = perf_counter()
    stamps = {}
    with Popen([*wrapper, binary.resolve(), "-p", provider, "-s", source, "-m", "map.yml",
                "--strict", "-o", output, "-v"], cwd=work, stderr=PIPE) as child:
        for line in child.stderr:
            if wrapper and line.startswith(b"cli_peak_KiB="):
                stamps["cli_peak_KiB"] = int(line.split(b"=")[1])
            match = re.search(rb"stage=(read|map|transform|render|commit)\b", line)
            if match:
                stamps[match[1].decode()] = (perf_counter() - start) * 1000
            if b"unmatched=" in line:
                raise SystemExit("unexpected unmatched lot")
        _, status, usage = os.wait4(child.pid, 0)
        child.returncode = os.waitstatus_to_exitcode(status)
        if child.returncode:
            raise SystemExit(f"{binary.name} failed with code {child.returncode}")
    # 使用轻量启动器时，这里的 wait4 只量到启动器，导入器峰值要用它单独报告的值。
    if not wrapper:
        stamps["peak_KiB"] = usage.ru_maxrss
    elif "cli_peak_KiB" not in stamps:
        raise SystemExit("missing child RSS measurement")
    return dict(stamps, elapsed=(perf_counter() - start) * 1000)


def profile(work, name, provider="alipay", source="input.csv"):
    """交替运行两个版本，先核对笔数，再以首轮输出为参照逐块验证每次结果。"""
    profiles = [[], []]
    expected, output = work / "expected.bean", work / "result.bean"
    expected.unlink(missing_ok=True)
    for trial in range(args.runs):
        for i in (trial % 2, 1 - trial % 2):
            profiles[i].append(measure((args.old, args.new)[i], work, provider, source, output))
            if not expected.exists():
                with output.open("rb") as f:
                    if sum(bool(re.match(rb"^\d{4}-\d\d-\d\d [*!]", line)) for line in f) != args.rows:
                        raise SystemExit(f"{name} transaction count mismatch")
                output.rename(expected)
            else:
                with expected.open("rb") as left, output.open("rb") as right:
                    # 比完左侧全部块后再读右侧一个字节，排除前缀相同但尾部多写的情况。
                    if any(block != right.read(len(block)) for block in iter(lambda: left.read(65536), b"")) or right.read(1):
                        raise SystemExit(f"{name} output mismatch")
    for label, trials in zip(("old", "new"), profiles):
        print(name, label, "median cumulative ms and peak KiB",
              {key: round(median(t[key] for t in trials), 1) for key in trials[0]}, flush=True)


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("old", type=Path)
parser.add_argument("new", type=Path)
parser.add_argument("--runs", type=int, default=3)
parser.add_argument("--rows", type=int, default=100000)
parser.add_argument("--rss-helper", type=Path, help="run via the compiled Linux measure_rss.c helper")
parser.add_argument("--all", action="store_true", help="also exercise XLSX, cash sorting, long text and FIFO")
parser.add_argument("--stress", action="store_true", help="add just long text and sparse FIFO to cash")
args = parser.parse_args()
if args.runs < 1 or args.rows < 1 or not sys.platform.startswith("linux"):
    parser.error("requires Linux, --runs >= 1 and --rows >= 1")

with TemporaryDirectory() as folder:
    work = Path(folder)
    csv = work / "input.csv"
    mapping = work / "map.yml"
    with csv.open("w") as f:
        f.write("day,value,shop\n")
        for _ in range(args.rows):
            f.write("2026-02-01,30.10,shop-12345\n")
    mapping.write_text("date: day\namount: value\npayee: shop\n")
    profile(work, "cash")
    if args.all:
        workbook(work / "input.xlsx", args.rows)
        profile(work, "xlsx", source="input.xlsx")
        with csv.open("w") as f:
            f.write("day,value,shop,id\n")
            for i in range(args.rows):
                f.write(f"2026-02-{28-i%28:02},30.10,shop-{i},A{(i*17)%1009}\n")
        mapping.write_text("date: day\namount: value\npayee: shop\nreference: id\n")
        profile(work, "cash-order")
    if args.all or args.stress:
        # 每笔长文本都不同，并含中文、引号和换行，避免只测简单的整行复制。
        # 乱序样本既有相邻同键，也有隔开后再次出现的同键，检查合并和重排能否同时保序。
        memo = '账单-長文-' * 80
        mapping.write_text("date: day\namount: value\nnarration: memo\n")
        for name, mixed in [("cash-long", False), ("cash-long-order", True)]:
            with csv.open("w") as f:
                f.write("day,value,memo\n")
                for i in range(args.rows):
                    day = 28 - (i // 2) % 28 if mixed else 1
                    f.write(f'2026-02-{day:02},30.10,"{memo}{i},""tag""\nend"\n')
            profile(work, name)

        trades = "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\n"
        mapping.write_text(trades + "currency: ccy\nfee: fee\ntax: tax\namount: cash\nsecurity_name: stock\n"
                           "reference: id\nnarration: memo\nstatus: state\npayee: shop\n")
        with csv.open("w") as f:
            f.write("day,side,symbol,units,price,ccy,fee,tax,cash,stock,id,memo,state,shop\n")
            for i in range(args.rows):
                trade = "09:00:00,buy,XYZ,1,10" if i % 2 == 0 else "11:00:00,sell,XYZ,1,15"
                cash = -10 if i % 2 == 0 else 15
                tail = (f"CNY,0,0,{cash},Stock,ID-{i},trade,ok,broker"
                        if i % 4093 == 0 or i == args.rows - 1 else "," * 8)
                f.write(f"2026-02-01 {trade},{tail}\n")
        profile(work, "fifo-sparse", "futu")
    if args.all:
        mapping.write_text(trades)
        for name, mixed in [("fifo", False), ("fifo-mixed", True)]:
            with csv.open("w") as f:
                f.write("day,side,symbol,units,price\n")
                for i in range(args.rows):
                    buy = i % 2 == 0 if mixed else i < (args.rows + 1) // 2
                    f.write("2026-02-01 09:00:00,buy,XYZ,1,10\n" if buy
                            else "2026-02-01 11:00:00,sell,XYZ,1,15\n")
            profile(work, name, "futu")

        # 宽表同时改变成交时间、单价、佣金、证券代码、可空文本和参考号。
        # 用它检查先暂存、排序再还原源行时的内存开销及字段完整性。
        mapping.write_text(mapping.read_text() +
                           "currency: ccy\nfee: fee\ntax: tax\nsecurity_name: stock\n"
                           "reference: id\nnarration: memo\ncommission_date: placed\n"
                           "extra_fields: {market: market, broker: broker, note: note, status: status}\n")
        with csv.open("w") as f:
            f.write("day,side,symbol,units,price,ccy,fee,tax,stock,id,memo,placed,market,broker,note,status\n")
            for i in range(args.rows):
                n = i // 2
                day = f"2026-02-{28 - n % 28:02}"
                side = "09:00:00,buy" if i % 2 == 0 else "11:00:00,sell"
                note = f"note-{n}" if n % 3 else ""
                f.write(f"{day} {side},SYM{n % 17},0.25,{10 + i % 37},USD,0.01,0,Stock-{n % 17},"
                        f"ID-{i},trade,{day},TEST,broker,{note},ok\n")
        profile(work, "fifo-wide", "futu")
