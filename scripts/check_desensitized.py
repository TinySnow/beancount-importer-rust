"""只读对照两份程序的严格导入结果，终端只报告汇总信息。

账本字节与诊断仅用于本地判定。共同成功、恢复成功、回退、内容变化分别统计，
不能把新版本多导出的笔数当作原有文件内容一致的证据。跨来源导出也可能重叠。
"""
import argparse
import re
import subprocess
from collections import Counter
from pathlib import Path
from statistics import median
from time import perf_counter
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parents[1]
DATA = Path("/extra/beancount/desensitized/data")
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("old", type=Path)
parser.add_argument("new", type=Path)
parser.add_argument("--runs", type=int, default=3)
parser.add_argument("--expect-identical", type=int, help="require this many byte-identical successes")
parser.add_argument("--batch", action="store_true", help="also compare one strict process for the common successful files")
parser.add_argument("--phase2", action="store_true", help="verify the mounted phase-two snapshot counts")
args = parser.parse_args()
if not DATA.is_dir() or args.runs < 1:
    parser.error("mount /extra/beancount/desensitized and set --runs >= 1")


def execute(binary, provider, file):
    """运行一次严格导入，检查退出状态、成功时的非空正文和失败时的空输出。"""
    start = perf_counter()
    result = subprocess.run([binary.resolve(), "-p", provider, "-s", file, "--strict"],
                            cwd=ROOT, capture_output=True, timeout=60)
    elapsed = perf_counter() - start
    if result.returncode not in (0, 1) or b"panicked" in result.stderr:
        raise RuntimeError(f"{provider} abnormal exit {result.returncode}")
    if result.returncode == 0:
        if not result.stdout:
            raise RuntimeError(f"{provider} empty success")
        return result.stdout, elapsed, "ok"
    if result.stdout:
        raise RuntimeError(f"{provider} rejected import produced stdout")
        # 固定样本还约定了哪些业务无法可靠导入，防止因其他错误拒绝同一文件却通过对照。
    if args.phase2 and binary == args.new:
        expected = {"alipay": "成功退款", "yinhe": "Cannot determine buy/sell direction",
                    "jd": "invalid decimal in column '金额'"}
        if provider not in expected or expected[provider].encode() not in result.stderr:
            raise RuntimeError(f"{provider} unexpected rejection reason")
    cause = next((key for key in ("成功退款", "missing column", "no matching header", "invalid decimal",
                                  "stage=inventory", "stage=pnl", "stage=transform",
                                  "stage=config", "stage=read") if key.encode() in result.stderr),
                 "other")
    return None, elapsed, cause


common = []
totals = Counter()
times = [[0.0] * args.runs for _ in range(2)]
for folder in sorted(DATA.iterdir()):
    if not folder.is_dir():
        continue
    provider = "yinhe" if folder.name == "galaxy" else folder.name
    stats = Counter()
    for file in sorted(folder.rglob("*")):
        if not file.is_file():
            continue
        if not list((ROOT / "config").glob(f"*/{provider}.yml")):
            stats["unsupported"] += 1
            continue
        first = None
        for trial in range(args.runs):
            results = [None, None]
            for i in (trial % 2, 1 - trial % 2):
                results[i] = execute((args.old, args.new)[i], provider, file)
            old, new = (row[0] for row in results)
            # 版本间一致之外，还要验证同一程序多次执行没有输出漂移。
            if first is not None and first != (old, new):
                raise RuntimeError(f"{provider} nondeterministic result")
            first = old, new
            if old is not None and new is not None:
                for i in range(2):
                    times[i][trial] += results[i][1]
        if old is not None:
            stats["old_tx"] += len(re.findall(rb"^\d{4}-\d\d-\d\d [*!]", old, re.M))
        if new is not None:
            stats["new_tx"] += len(re.findall(rb"^\d{4}-\d\d-\d\d [*!]", new, re.M))
        if new is None:
            stats["regression" if old is not None else results[1][2]] += 1
        elif old is None:
            stats["recovered"] += 1
        else:
            stats["identical" if old == new else "changed"] += 1
            if args.batch:
                common.append((provider, file, new))
    if args.phase2 and provider in {"alipay", "ccb"}:
        if stats["new_tx"] != {"alipay": 9500, "ccb": 240}[provider]:
            raise SystemExit(f"{provider} unexpected transaction count")
    totals.update(stats)
    print(provider, dict(stats))
print("total", dict(totals))
old_time, new_time = map(median, times)
if new_time:
    print(f"common successful files old={old_time:.4f}s new={new_time:.4f}s "
          f"speedup={old_time/new_time:.2f}x")
if args.batch:
    # 批次只引用临时目录中的匿名链接，账单与账本均不复制到临时目录。
    with TemporaryDirectory() as temp:
        work = Path(temp)
        manifest = work / "batch.yml"
        tasks = ["imports:"]
        for i, (provider, file, _) in enumerate(common):
            link = work / f"input{i}{file.suffix}"
            link.symlink_to(file)
            tasks.append(f"  - {{provider: {provider}, source: {link.name}}}")
        manifest.write_text("\n".join(tasks))
        expected = b"".join(row[2] for row in common)
        batch_times = [[], []]
        # 批量标准输出应等于逐文件成功结果按任务顺序拼接的字节，空行也要一致。
        for trial in range(args.runs):
            for i in (trial % 2, 1 - trial % 2):
                command = [(args.old, args.new)[i].resolve(), "--strict", "--batch", manifest]
                start = perf_counter()
                res = subprocess.run(command, cwd=ROOT, capture_output=True, timeout=120)
                batch_times[i].append(perf_counter() - start)
                if res.returncode or res.stdout != expected:
                    raise SystemExit(f"batch {i} differs from per-file output, exit={res.returncode}")
        old_batch, new_batch = map(median, batch_times)
        print(f"single process batch files={len(common)} old={old_batch:.4f}s new={new_batch:.4f}s "
              f"speedup={old_batch/new_batch:.2f}x")

# 用样本期之后的一笔合成买入触发历史文件解析和回放，无须向用户的账本追加记录。
# 这个探针能发现解析失败与未匹配告警，不能证明每个历史批次的余额都正确。
with TemporaryDirectory() as temp:
    work = Path(temp)
    ledger = DATA.parent / "ledger"
    (work / "config.yml").write_text(f"inventory_seed_files: [{ledger}]\n")
    (work / "fields.yml").write_text(
        "date: day\ntransaction_type: side\nsymbol: symbol\nquantity: units\nunit_price: price\n")
    (work / "probe.csv").write_text("day,side,symbol,units,price\n2099-02-02,buy,PROBE,1,15\n")
    outputs = []
    for binary in (args.old, args.new):
        res = subprocess.run([binary.resolve(), "-p", "futu", "-s", "probe.csv", "-m", "fields.yml",
                              "--strict"], cwd=work, capture_output=True, timeout=60)
        if res.returncode or not res.stdout:
            raise SystemExit("seed replay failed")
        if args.phase2 and (len(list(ledger.rglob("*.bean"))) != 351 or b"unmatched=" in res.stderr):
            raise SystemExit("unexpected seed replay count or warning")
        outputs.append(res.stdout)
        print("seed files", len(list(ledger.rglob("*.bean"))), "unmatched warnings",
              res.stderr.count(b"unmatched="))
    if outputs[0] != outputs[1]:
        raise SystemExit("seed replay probe changed")

if totals["regression"] or totals["changed"] or not totals["identical"]:
    raise SystemExit("review regressions or changed output before accepting this result")


# 下列数量是这套固定样本的核对基准，更新前需逐项查明新增或减少的原因。
if args.expect_identical is not None and totals["identical"] != args.expect_identical:
    raise SystemExit("unexpected number of byte-identical successes")
if args.phase2:
    expected = {"new_tx": 12601, "成功退款": 1, "invalid decimal": 1,
                "stage=transform": 4, "unsupported": 3}
    if (totals["identical"] + totals["recovered"] != 128
            or any(totals[key] != value for key, value in expected.items())):
        raise SystemExit("phase-two sample changed, review the aggregate counts")
