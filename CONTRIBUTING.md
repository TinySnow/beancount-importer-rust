# CONTRIBUTING

开发者手册：架构设计、开发调试、发布流程、新增供应商。

## 1. 架构设计

### 1.1 总体流程

CLI 按任务预检输入路径、规则、映射和输出配置。同一批内，供应商、配置路径、全局配置路径、映射路径和严格模式都一致时，共享只读预检结果。每个任务单独读取源文件、初始化库存和生成账本。交易只在单行转换与结算期间保留，正文按块暂存，整个任务的映射、转换和结算完成后才对外写出。

```text
账单文件(CSV/XLS/XLSX/XLSM/XLSB)
  -> TabularRecordReader::visit
  -> RawRecord（证券先按源日期、委托日、成交时间和输入顺序排列）
  -> Provider::transform + RuleEngine（全局规则及供应商规则）
  -> Transaction
  -> 有成本的交易逐笔处理库存及收益（inventory、pnl）
  -> Ledger::push 汇总指令并渲染，现金流记录排序键和正文位置
  -> Ledger::write 输出指令及有序正文
  -> 文件同步及原子替换，或标准输出
```

### 1.2 模块分层

- **`runtime`**：入口编排与 I/O。`config_loader/*` 加载合并配置、`cli/*` 参数模型、`reader/tabular/*` CSV/XLSX 读取、`writer/beancount_writer/*` 文本渲染、`provider_registry.rs` provider 注册表、`pipeline.rs` 按源成交时间处理证券交易，按输出顺序排列现金流，仅对有成本的交易执行库存与收益计算、`sorting.rs` 稳定排序、`inventory/*` lot 补全、`pnl.rs` 逐笔收益元数据。
- **`interface`**：`Provider` trait（`name/description/display_name/parse/transform`）+ `parse_tabular_source` 辅助函数。
- **`model`**：纯领域层。`data/raw_record.rs` 中间记录、`rule/*` 规则、`transaction/*` 交易模型、`account/*` `config/*` `mapping/*` 数据结构。
- **`providers`**：`third_party/*` `banks/*` `securities/*` 各供应商；`shared/cashflow/*` 通用收支模型、`shared/securities/*` 通用证券模型、`shared/transaction_enricher.rs` 元数据写入。
- **`utils`**：编码识别、金额解析、metadata key 归一化。

### 1.3 规则引擎

- 执行顺序：`global_rules` → provider `rules` → 各自 `priority` 升序 → 条件数升序 → 文件顺序。
- 结果合并：单值字段后命中覆盖；`metadata` 按 key 合并；`tags/links` 追加；`ignore` 一旦 true 持续 true。
- 行为控制：`terminal: true` 命中即停止；`ignore: true` 不输出。

### 1.4 现金流与证券两条转换链

- **现金流链**（bank / third-party）：优先看 `transaction_type` 关键词判方向，回退金额符号。支出借费用贷资产，收入借资产贷收入。
- **证券链**（securities）：普通买入/卖出、逆回购（固定面值 100 CNY/份）、银证转账（仅资产划转，不走 pnl/rounding）。

### 表格读取和转换

内置供应商共用表格读取器。CLI 预检将提取正则编译一次，读取阶段通过 `TabularRecordReader::visit` 逐行回调。库调用者仍可用 `read_file` 或 `Provider::parse` 收集完整列表。回调返回错误时读取停止，后面的行仍可能有错误，因此回调中不要提前提交输出。扩展内置供应商时需注意 CLI 直接使用表格读取器，单独覆盖 `Provider::parse` 只影响该库接口。

CSV 复用当前行的单元格缓冲，变宽或变窄时同步更新列数。按表头预绑定候选列，遇到空值继续按原优先级查找。CSV 在自动识别和兼容 UTF-8 回退时先用固定缓冲校验编码，再按同一编码解码。表头恢复依据解码后的记录字节位置，不能直接拿该位置跳转原始 GBK 文件。

XLSX、XLSM、XLSB 使用 calamine 的单元格读取器，按实际坐标组成行。日期、金额、表头及空白列均沿用原有语义。无表头或使用支付宝、建行内置模板时先扫描实际占用的列范围，不能用可能过期的工作表尺寸替代。部分匹配或表头位于配置跳过位置之前时可能回读，同一行只回调一次。共享字符串仍由工作簿持有，旧版 XLS 仍加载整表。

存在证券代码映射时，`TradeRows` 仅保存有值的文本和十进制数。每行各用一个字节表示两组字段的存在性，零与空字符串仍有独立位置。文本和扩展键值共用 `csv::StringRecord`，数字保留原始精度。新增字段需同步更新 `trade_columns!`，超过八列时需扩展相应位图。排序键保留源时间、输入次序、行号和字段范围，按序恢复单行。委托日缺失时仅在比较中使用交易日。只要有一行含证券代码，所有行按源顺序键排序后逐笔消费。相同时间的交易保持输入顺序，展示元数据和订单号不能改变 FIFO。首笔成功转换的日期决定历史回放截止日，遇到第一笔涉及成本的交易才加载历史。全部代码为空时仍按现金流规则排序。

CLI 使用 64 KiB 的目标块大小，按完整交易切块。正文第一次达到 1 MiB 时，若已接收的交易有序，用标准库独占创建临时文件。Unix 在写入前解除目录链接，Windows 使用关闭删除标志。已乱序的现金流允许暂存至 16 MiB，以减少随机读取。同键连续交易尽量共享一段字节范围，长段在交易边界切开，同键各段按原始偏移排序。单笔超长交易、排序键、证券源字段、未匹配项和持仓仍可能增加内存。CLI 在完整转换成功后才写出指令和正文。公共 `BeancountWriter::write` 保留调用方给定的交易顺序，并与 CLI 共用指令汇总和单笔渲染。

### 1.5 输出层

- 交易按日期排序输出，结果稳定。
- 自动写出 `commodity`（非法币且涉及持仓/价格时）。
- 可选写出 `open`（`emit_open_directives=true`）。
- metadata 按 key 排序，输出可比较。

## 2. 开发与调试

### 2.1 建议开发流程

1. 修改代码或配置。
2. `cargo fmt --check`
3. `cargo test --quiet`
4. 用真实或脱敏样本跑一次 `cargo run`。
5. 用 Beancount 工具链做语法与平账检查（可选但推荐）。

### 2.2 常用命令

```bash
cargo run -- --help

# 用白盒样本做快速回归（使用 testsets/ 专用配置，避免与真实导出模板耦合）
cargo run -- --provider alipay --source testsets/支付宝交易明细测试数据集.csv --config testsets/config/third_party/alipay.yml --global-config testsets/config/global.yml --output tmp/output/dev-alipay.beancount --log-level info
cargo run -- --provider yinhe --source <your-yinhe-statement.xlsx> --config config/securities/yinhe.yml --output tmp/output/dev-yinhe.beancount --log-level info

# 严格模式回归
cargo run -- --provider alipay --source testsets/支付宝交易明细测试数据集.csv --config testsets/config/third_party/alipay.yml --global-config testsets/config/global.yml --strict --log-level info
```

六家现金流供应商的白盒数据集已由 `tests/e2e_testsets.rs` 覆盖，`cargo test --quiet`
会以严格模式跑完整链路。白盒配置位于 `testsets/config/` 与 `testsets/mapping/`，
与发布模板 `config/`、`mapping/` 相互独立：前两者对齐白盒 CSV 的简化列名，后者对齐
真实导出格式。详见 `testsets/白盒测试数据集说明.md`。

### 2.3 日志级别

- 日常：`--log-level info`；定位问题：`debug`；深入追踪：`trace`；只看错误：`error`。
- 关注日志行：`CSV/XLSX headers`、`parsing complete`、`Transformation complete: success / ignored / failed`。

### 2.4 典型问题排查

- **表头不匹配**（字段大量为空）：看 `stage=header` 的行号与列数、`stage=map` 的失败计数，检查 `skip_header_lines`/`has_header_row`。
- **编码乱码**：配 `tabular_options.encoding` 为 `auto`/`UTF-8`/`GBK`，看日志"检测到编码"。
- **strict 差异**：非 strict 坏行告警跳过；strict 直接失败，适合 CI 把关。
- **卖出证券分录看不懂**：多出的 `pnl_account` 行是"已实现盈亏承接行"，不是额外手续费。

### 2.5 测试重点

`tests/financial_regressions.rs` 直接启动二进制，覆盖发布模板的外币记账、同日多笔买卖和手续费、跨期持仓、坏金额与溢出、配置覆盖和字符串转义。`tests/output_faults.rs` 用回环 TCP、短写、写入中断、超时验证 `Write` 接口。合成的 `tests/fixtures/sparse.xlsx` 专门覆盖过期的工作表尺寸、空行、起始列偏移和末行扩列。CLI 本身不依赖网络。断连和写出零字节均应返回错误，禁止在部分写出后自动重放整笔交易。性能比较和脱敏数据回放见 [REFACTOR.md](REFACTOR.md)。

`tests/fixtures/yinhe.xlsx` 为合成数据，只含说明行、表头、利息归本和一买一卖。对应的批量回归测试使用内嵌银河映射，在隔离目录内写出结果，同时检查第二个任务配置错误时第一个任务的旧账本不变。

对比性能时先保留旧版 release 二进制，使用同一工具链编译改动，再运行以下命令。

```sh
cargo build --release --locked
python3 scripts/bench_import.py /path/to/old-binary target/release/beancount-importer-rust --runs 3 --lots 50000
python3 scripts/profile_cash.py /path/to/old-binary target/release/beancount-importer-rust --all --runs 5
```

`profile_cash.py --all` 覆盖现金流、稀疏工作表、含订单号的乱序现金流、两组长文本和四组 FIFO。用 `--stress` 可只对照普通现金流、顺序及乱序长文本和末行有值的稀疏证券列。默认的 Linux `wait4` 峰值包含启动时继承的 Python 进程内存。用 `--rss-helper` 可通过轻量进程复测峰值，编译命令见 [REFACTOR.md](REFACTOR.md)。该模式增加了一次进程启动，耗时请用默认模式比较。脚本交替运行新旧二进制，计时包括进程启动、配置加载、读入、转换和文件写出，每次逐字节检查输出。测试数据生成与比对耗时不计入。只有单字段必要等值条件进入规则索引，多字段和 OR 条件保留完整匹配。每次修改索引需验证顺序、覆盖和 terminal 行为。


- 单元测试：规则条件匹配、metadata key 归一化、金额解析与 transform、Writer 输出语法。
- 集成测试：`tests/e2e_testsets.rs` 覆盖六家现金流供应商的白盒端到端回归；此外关注真实样本、含说明头/多编码/列数不齐边界输入、strict 与非 strict 两种模式。

## 3. 发布流程

使用 **GitHub Releases + tag 触发的 GitHub Actions 自动构建**（`.github/workflows/release.yml`）。

### 3.1 发布前检查

```bash
cargo fmt --check
cargo test --quiet
```

至少跑两个端到端样本（1 个现金流 + 1 个证券），并确认 `CHANGELOG.md` 与 `Cargo.toml` 版本号已更新。

### 3.2 发布步骤

1. 提交本次版本相关变更（代码、配置、文档、changelog），版本号 `vMAJOR.MINOR.PATCH`。
2. 打 tag 并推送：

```bash
git tag v0.2.0
git push origin v0.2.0
```

3. 等待 Actions `Release` workflow 完成，到 Releases 页面检查平台包齐全、`SHA256SUMS` 存在、说明准确。
4. 从 Release 下载任意平台包做冒烟测试：`./beancount-importer-rust --help` + 一条导入命令。

### 3.3 回滚与热修

严重问题：立刻创建修复 commit → 重发补丁版本（如 `v0.2.1`），**不要覆盖已有 tag**。

## 4. 新增供应商

### 4.1 先判断是否需要写 Rust 代码

- 只是"同一 provider 的新账单模板/新列名变体" → 只改 YAML（`config/` + `mapping/`）。
- 全新 provider 名称 → 必须新增 Rust provider 并注册。

分类固定三种：`third_party` / `banks` / `securities`。

### 4.2 需要改哪些文件

新增普通现金流 provider 只需三处改动。

1. 在 `src/providers/<category>/mod.rs` 声明 `cashflow_provider!`，将实例加入 `all()`。注册表自动汇总各类别。
2. 添加 `config/<category>/<name>.yml`。
3. 添加 `mapping/<category>/<name>.yml`。

证券 provider 额外：`securities_accounts.cash_account`（强烈建议显式配置）+ `output.booking_method: "FIFO"`。

### 4.3 建议执行顺序

1. 确定 `provider id`（小写、稳定、不要改名）。
2. 检查能否复用现金流声明或证券转换函数。
3. 特殊业务单独实现 `Provider::transform`，通用表格可以复用默认的 `parse`。
4. 在所属类别的 `all()` 中添加实例。
5. 写 `mapping` 最小版（先保证 `date`、`amount` 可读）。
6. 写 `config` 最小版（`default.*` + 读取参数）。
7. 真实样本跑普通模式，确认产出 `.beancount`。
8. 同一样本跑 strict 模式，修掉解析/映射错误。
9. 再补 `rules` 和 `extra_fields`。
10. 最后 `cargo test --quiet`。

### 4.4 mapping 必填字段

- 现金流硬必填：`date`、`amount`；强烈建议 `transaction_type`（否则靠金额符号判方向，退款/冲正容易误判）。
- 证券硬必填：`date` +（买卖）`symbol`/`quantity`/`amount 或 unit_price`；银证转账 `amount`/`transaction_type`。
- **其他 mapping 相关推荐配置做法，参见 [CONFIGURATION](CONFIGURATION.md) 一节的 6.0 Mapping 配置推荐写法（人工编写，非大模型生成），请注意，extra_fields 中的字段与供应商账单文件中的字段一一映射这一层的工作，应交由用户侧自己配置，而非开发者新增供应商的上游侧提前配置**
  - 如果开发者提前一一映射了 extra_fields 中的字段，可能会出现开发者提供的 extra_fields 映射模板中的英文 key 值习惯与用户不符，需要大面积修改
  - 用户也会失去自定义字段映射的能力

现金流 mapping 模板：

```yaml
date: "交易时间"
amount:
  column: "金额"
  transform: abs
transaction_type: "收/支"
payee: "交易对方"
narration: "摘要"
reference: "交易单号"
currency: "币种"
date_formats:
  - "%Y-%m-%d %H:%M:%S"
  - "%Y-%m-%d"
extra_fields:
  orderId: "交易单号"
  payTime: "交易时间"
```

证券 mapping 模板：

```yaml
date: "成交日期"
transaction_type: "业务类型"
symbol: "证券代码"
security_name: "证券名称"
quantity: "成交数量"
unit_price: "成交价格"
amount: "发生金额"
currency: "币种"
reference: "订单号"
fee: "手续费"
tax: "税费"
date_formats:
  - "%Y%m%d"
  - "%Y-%m-%d"
extra_fields:
  market: "市场"
  account: "账户"
```

### 4.5 provider 配置模板

- 基于与 mapping 配置中相同的理由，新增 provider 时，我们也不推荐在 rules 中添加任何规则（自定义规则应交由用户，否则可能发生冲突）

现金流：

```yaml
name: "示例平台"
mapping_file: "mapping/<category>/<provider>.yml"

default:
  asset_account: "Assets:Wallet:<Provider>:Balance"
  expense_account: "Expenses:Unknown"
  income_account: "Income:Unknown"
  currency: "CNY"

tabular_options:
  delimiter: ","
  flexible: true
  encoding: "auto"

skip_header_lines: 0
has_header_row: true

output:
  date_format: "%Y-%m-%d"
  decimal_places: 2

rules: []
```

证券：

```yaml
name: "示例券商"
mapping_file: "mapping/securities/<provider>.yml"

default:
  asset_account: "Assets:Broker:<Provider>:Securities"
  expense_account: "Expenses:Investing:Fees"
  income_account: "Income:Investing:Capital-Gains"
  currency: "CNY"

securities_accounts:
  cash_account: "Assets:Broker:<Provider>:Cash"

tabular_options:
  delimiter: ","
  flexible: true
  encoding: "auto"

skip_header_lines: 0
has_header_row: true

output:
  date_format: "%Y-%m-%d"
  decimal_places: 4
  booking_method: "FIFO"

rules: []
```

### 4.6 Rust provider 模板

普通现金流可以直接在类别模块使用以下声明。

```rust
cashflow_provider!(example, ExampleProvider, "示例银行", "Example Bank", "Assets:Bank:Example");
```

证券适配器可参考 `src/providers/securities/futu.rs`。只有涉及特殊业务归一化时才需要类似银河证券的单独分支。

### 4.7 何时需要特化逻辑

90% 的接入只需共享转换器 + YAML。仅以下场景才在 provider 里做特化：上游交易类型必须先归一化、某类记录要走专门分录路径（如"利息归本无证券代码"）、必须注入平台专属字段修正。特化时先处理特例分支，剩余记录回落共享转换器，不要复制 shared 的完整分录逻辑。

### 4.8 新增标准字段（模型扩展）

先判断是否真需要：能否用 `extra_fields` 承载？能否用现有标准字段 + 规则表达？只有"必须强类型参与转换逻辑"（金额计算、证券分录构建）才升级标准字段。改动涉及 `raw_record.rs`、`field_mapping.rs`、`reader/tabular/*`、`rule_action.rs`/`match_result.rs` 等，评审成本高，需在 PR 里明确动机。

### 4.9 端到端验证

```bash
cargo run -- --provider <name> --source <sample> --config config/<category>/<name>.yml --output tmp/output/<name>.beancount --log-level info
cargo run -- --provider <name> --source <sample> --config config/<category>/<name>.yml --strict --output tmp/output/<name>-strict.beancount --log-level info
cargo test --quiet
```

现金流至少覆盖：支出、收入、退款/冲正、币种缺失、对手方缺失、应忽略记录。证券至少覆盖：买入、卖出、银证转入、银证转出、手续费/税费非零、缺 amount 但有 unit_price、应忽略记录。

### 4.10 常见失败与排查

| 报错/现象 | 常见根因 | 修复动作 |
|---|---|---|
| `Unknown provider` | 未注册或 `name()` 不一致 | 检查 `provider_registry.rs` 注册项和 `name()` |
| `No field mapping file found` | `mapping_file` 错或目录错 | 改为 `mapping/<category>/<provider>.yml` 并确认存在 |
| `Missing date` | `date` 列名/格式不匹配 | 修 `date` 映射并补 `date_formats` |
| `Missing amount` | 金额列未映射或无法解析 | 修 `amount` 映射、必要时 `transform: abs` |
| `Missing security symbol` | 证券交易未映射 `symbol` | 修 `symbol` 映射或将非交易类型先 `ignore` |
| strict 下 `field count mismatch` | 分隔符/表头设置错 | 修 `delimiter`、`skip_header_lines`、`has_header_row` |
| `stage=map` 或 `stage=config` | `regex_extract` 非法或列名拼错 | 修正正则/列名后重跑 strict |

### 财务事件与回放验证

读取器在执行规则前解析源委托日、成交时间和分拆参数。内置供应商通过 `Transaction::event()` 提供只读的 `FinancialEvent`。该字段不会由反序列化恢复。现金、买卖和分拆共用展示字段处理。证券库存只根据已验证的事件与过账结算。需要新财务字段时应扩展映射和事件，并提供冲突、空值、零值与跨期测试。请勿从渲染结果反推金额、费用或排序键。

公共读取器在打开源文件前检查编码、分隔符和映射正则。直接调用 `Provider::transform` 得到的分拆尚未结算，公共写出器会在写出指令前拒绝它。需要自动回放与 FIFO 结算时可使用 `runtime::run` 或 `runtime::run_batch`。严格模式下任何结算错误都必须保留原文件。非严格模式可跳过独立的映射或转换错误，库存结算失败仍终止当前任务。

新回归包括三次独立导入的买入、分拆、清仓与超卖，循环小数的写出及回读，以及伪造元数据和规则别名冲突。库存索引另以固定种子生成 4,000 次操作，与线性扫描逐步比对。验收脚本的 `--batch` 会用匿名链接组成临时任务，核对单进程输出与逐文件输出拼接的全部字节。请勿将样本、完整错误流或导入结果提交到仓库。
