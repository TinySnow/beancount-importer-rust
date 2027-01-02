"""在相同合成输入上比较两份命令行程序，每轮都核对完整输出。

计时包括进程启动、配置加载、转换和写文件。样本生成及结果比较在计时区间之外。
六组负载分别观察普通收支、正则提取、等值规则、当期持仓与跨期指定成本回放。
"""
import argparse
from pathlib import Path
from statistics import median
from subprocess import run
from tempfile import TemporaryDirectory
from time import perf_counter

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("old", type=Path)
parser.add_argument("new", type=Path)
parser.add_argument("--runs", type=int, default=3)
parser.add_argument("--lots", type=int, default=30000)
parser.add_argument("--target-lots", type=int, default=60000,
                    help="lots per cost for targeted seed replay (0 disables)")
args = parser.parse_args()
if min(args.runs, args.lots) < 1 or args.target_lots < 0:
    parser.error("--runs and --lots must be positive, --target-lots must be nonnegative")


def measure(work, name, provider, csv, mapping, config="", required=b""):
    """用同一份输入交替运行两个版本。首份非空结果作为字节参照，required 另查关键分录。"""
    (work / "input.csv").write_text(csv)
    (work / "fields.yml").write_text(mapping)
    (work / "provider.yml").write_text(config or "{}")
    (work / "seed.bean").touch()
    times = [[], []]
    expected = None
    for trial in range(args.runs):
        # 下一轮交换先后顺序，减少文件缓存和进程预热对固定一方的影响。
        for i in (trial % 2, 1 - trial % 2):
            binary = (args.old, args.new)[i].resolve()
            (work / "result.bean").unlink(missing_ok=True)
            start = perf_counter()
            run([binary, "-p", provider, "-s", "input.csv", "-c", "provider.yml",
                 "-m", "fields.yml", "-o", "result.bean", "--strict", "-q"],
                cwd=work, check=True)
            times[i].append(perf_counter() - start)
            result = (work / "result.bean").read_bytes()
            if not result or required not in result or (expected is not None and result != expected):
                raise ValueError(f"{name} output mismatch")
            expected = result
    old, new = map(median, times)
    print(f"{name} rows={csv.count(chr(10))-1} old={old:.4f}s new={new:.4f}s "
          f"speedup={old/new:.2f}x identical bytes={len(expected)}", flush=True)


with TemporaryDirectory() as folder:
    work = Path(folder)
    cash = "day,value,shop\n" + "2026-02-01,30.10,shop-12345\n" * 10000
    fields = "date: day\namount: value\n"
    measure(work, "cash", "alipay", cash, fields + "payee: shop\n")
    measure(work, "regex", "alipay", cash, fields +
            r"payee: {column: shop, regex_extract: '^(\w+)-\d+$'}")
    measure(work, "two extractions", "alipay", cash, fields +
            r"payee: {column: shop, regex_extract: '^(\w+)-\d+$'}" + "\n" +
            r"reference: {column: shop, regex_extract: '^\w+-(\d+)$'}")
    rules = "rules:\n" + "".join(
        f"  - conditions: [{{field: payee, equals: shop-{i}}}]\n"
        f"    action: {{debit_account: 'Expenses:Shop{i}'}}\n"
        for i in range(11346, 12346))
    measure(work, "1000 exact rules", "alipay", cash, fields + "payee: shop\n", rules)
    trades = ("day,side,symbol,units,price\n" +
              "2026-02-01,buy,XYZ,1,10\n" * args.lots +
              "2026-02-02,sell,XYZ,1,12\n" * args.lots)
    measure(work, "FIFO", "futu", trades,
            "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\n",
            "inventory_seed_files: [seed.bean]\n")

    if args.target_lots:
        n = args.target_lots
        # 先买入两种成本，再只扣较贵的一组。较早的低价批次要一直留到最后的卖出。
        with (work / "seed.bean").open("w") as seed:
            for day, units, cost in [(1, 1, 10), (2, 1, 12), (3, -1, 12)]:
                seed.write(f'2026-01-{day:02} * "positions"\n')
                seed.write(f"  Assets:Investments  {units} XYZ {{{cost} CNY}}\n" * n)
                seed.write(f"  Assets:Cash  {-units * n * cost} CNY\n")
        measure(work, f"targeted FIFO seed_postings={3*n}", "futu",
                "day,side,symbol,units,price\n2026-02-02,sell,XYZ,1,15\n",
                "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\n",
                "inventory_seed_files: [seed.bean]\n", required=b"grossPnl: 5")
