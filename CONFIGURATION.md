# CONFIGURATION

本文档覆盖所有配置字段、规则语义、账户回退逻辑，以及从零开始写配置的最佳实践。

## 1. 配置加载顺序

1. `--global-config` → 否则 `config/global.yml`
2. `--config`（省略时先找 `config.yml`）→ 否则 `config/<banks|third_party|securities>/<provider>.yml` → 否则 `global.yml` 中的 `providers.<provider>`
3. `--mapping` → 否则 `mapping_file` → 否则 `mapping/<category>/<provider>.yml` → 否则内嵌映射

补充规则：

- provider 配置覆盖 global 默认值；未设定的字段回退 global
- `mapping_file` 相对路径优先按 provider 配置文件目录解析，其次按当前工作目录
- 内嵌 mapping 仅覆盖内置供应商

## 2. provider 结构

```yaml
name: "wechat"
mapping_file: "mapping/third_party/wechat.yml"

default:
  asset_account: "Assets:Wallet:WeChat:Balance"
  expense_account: "Expenses:Unknown"
  income_account: "Income:Unknown"
  currency: "CNY"

# 证券专用（可选）
securities_accounts:
  cash_account: "Assets:Broker:Galaxy:Cash"
  fee_account: "Expenses:Broker:Fee"            # 省略时回退 default.expense_account
  pnl_account: "Income:Broker:PnL"              # 省略时回退 default.income_account
  rounding_account: "Expenses:Broker:Rounding"  # 省略时推导自 fee_account
  repo_interest_account: "Income:Investing:Interest"
inventory_seed_files: []  # 历史 .bean 文件，跨账期 lot 预加载
inventory_seed_exclude_dirs: ["tmp"]  # 目录扫描时跳过的目录名（默认 ["tmp"]，用 [] 关闭）

tabular_options:
  delimiter: ","
  quote: '"'
  flexible: true
  encoding: "auto"

skip_header_lines: 0
has_header_row: true

output:
  date_format: "%Y-%m-%d"
  decimal_places: 2
  emit_open_directives: false
  booking_method: "FIFO"        # 可选，lot 匹配方法

rules: []
```

关键要点：

- `inventory_seed_files`：相对路径按 provider 配置目录解析，用于跨账期导入时预加载历史 lot
- `inventory_seed_exclude_dirs`：目录扫描时跳过的目录名列表（大小写不敏感），默认 `["tmp"]` 用于排除 batch 输出暂存目录
- 证券最小必填 4 项：`default.asset_account`、`securities_accounts.cash_account`、`default.expense_account`、`default.income_account`。`fee/pnl/rounding` 未配时自动回退（见 §7）
- 旧平铺字段（`default_cash_account` 等）已移除
- `skip_header_lines` 是从文件第一行开始计数的跳过行数。启用 `has_header_row` 且配置了 mapping 时，读取器会先检查该位置是否命中映射列名。配置正确时保持原有读取行为。
- 如果指定位置没有命中任何映射列名，CSV 读取器会在文件前 80 行中扫描表头，按标准字段和 `extra_fields` 的列名精确命中数选择得分最高的行，并使用最早的并列行。日志会记录检测到的原始行号和建议的 `skip_header_lines`，例如 `detected row 25 ... suggested skip_header_lines=24`。
- 前 80 行没有匹配候选时，读取失败会列出候选行号，并给出 `suggested skip_header_lines=<行号减一>`，同时提示检查 mapping 和源文件。没有表头或关闭 `has_header_row` 时不启用这项恢复。

## 3. tabular_options

| 字段 | 默认值 | 说明 |
|------|--------|------|
| `delimiter` | `,` | 分隔符 |
| `quote` | `"` | 引号字符 |
| `flexible` | `false` | 允许行列不齐 |
| `encoding` | `auto` | `UTF-8`/`GBK`/`auto` |
| `comment` | — | 注释行前缀 |
| `income_column` | — | 收入分列列名（银行类） |
| `expense_column` | — | 支出分列列名（银行类） |

`flexible` 与 `--strict` 的交互：`flexible=false` 时列数异常直接报错；`flexible=true` 时非 strict 下跳过坏行并记 warning，strict 下仍失败。

Excel 导出字面值自动清洗：`="0"` → `0`、`="240599141221"` → `240599141221`（仅处理 `="..."` 格式）。

## 4. output

| 字段 | 说明 |
|------|------|
| `date_format` | 交易日期输出格式 |
| `decimal_places` | 金额小数位 |
| `emit_open_directives` | 是否输出 `open` 指令 |
| `open_date` | `open` 日期，不填用最早交易日 |
| `booking_method` | lot 匹配方法（如 `"FIFO"`） |

Writer 自动输出 `commodity`，metadata 按键排序。供应商显式写出的 `decimal_places: 2` 和 `emit_open_directives: false` 会覆盖全局值。精度范围为 0 到 28。

FIFO 在没有历史文件时也会匹配本批买卖。同日交易优先参考源数据的委托日期和执行时间，同一时刻保持源文件顺序。跨期持仓按交易日期回放，忽略本批最早交易日及之后的历史记录。请提供完整的期初持仓，尤其要注意跨期部分卖出的情况。找不到足够持仓时，未匹配部分保留 `{}`，整笔卖出不计算收益，日志提示 `unmatched`。

本地成本匹配只支持 FIFO。其他 `booking_method` 由 Beancount 处理，不能同时指定 `inventory_seed_files`。关闭自动 `open` 时，请在主账本声明匹配方法。历史文件读取错误会阻止写出。历史解析器支持本工具生成的常见交易和成本格式，不能替代完整的 Beancount 解析器。

## 5. 规则系统

### 5.1 定义

规则中的正则匹配按原始分组编号替换。举例来说，`^(pre)?(foo)$` 匹配 `foo` 后，`{1}` 为空，`{2}` 为 `foo`。

为兼容已有规则，`action` 内未知字段会被忽略。`action.repo_interest_account` 不会设置收益账户。请使用供应商配置中的 `securities_accounts.repo_interest_account`。

```yaml
- name: "餐饮支出"
  conditions:
    - field: "type"
      equals: "支出"
    - field: "item"
      regex: "(咖啡|奶茶|外卖)"
  action:
    debit_account: "Expenses:Food"
    credit_account: "Assets:Wallet:WeChat:Balance"
    metadata: { scene: "daily" }
    tags: ["food"]
  priority: 10
  terminal: false
```

### 5.2 运算符

| 运算符 | 写法 | 语义 |
|--------|------|------|
| `equals` | `equals: "支出"` | 完全相等 |
| `contains` | `contains: "交通"` | 包含子串 |
| `regex` | `regex: "咖啡\|奶茶"` | 正则命中 |
| `starts_with` | `starts_with: "银行卡"` | 前缀匹配 |
| `ends_with` | `ends_with: "-TEST"` | 后缀匹配 |
| `in` | `in: ["A", "B"]` | 等于列表中任一项 |
| `not_empty` | `not_empty:` | 字段存在且非空 |
| `is_empty` | `is_empty:` | 字段为空或不存在 |
| `greater_than` | `greater_than: 100` | 数值大于阈值 |
| `less_than` | `less_than: 100` | 数值小于阈值 |
| `between` | `between: { min: 50, max: 200 }` | 闭区间 |

### 5.3 执行顺序

`global_rules` → provider `rules` → 各自内部 `priority` 升序 → 条件数升序 → 文件顺序。结论：**后执行规则覆盖先执行结果**。

### 5.4 多规则命中合并

- 单值字段（账户、payee、narration）：**后命中覆盖先命中**
- `metadata`：按 key 合并，后命中覆盖同 key
- `tags/links`：追加，**不去重**
- `ignore`：一旦为 `true` 保持 `true`

### 5.5 分层规则策略（减少规则数）

传统 N 种消费 × M 种支付方式 = N×M 条规则。分层写法只需 N+M 条：

```yaml
# Layer 1: 付款方式 → 贷方 (priority 100)
- name: "付款-余额"
  conditions: [{ field: "method", contains: "余额" }]
  action: { credit_account: "Assets:Wallet:Alipay:Balance" }
  priority: 100

# Layer 2: 消费类别 → 借方 (priority 10-20)
- name: "消费-餐饮"
  conditions: [{ field: "category", equals: "餐饮美食" }]
  action: { debit_account: "Expenses:Food" }
  priority: 10
```

Layer 2 只设 `debit_account`，`credit_account` 由 Layer 1 提供。两条规则各命中一半，合并后得到完整分录。

### 5.6 跨字段 OR 语法

不写 `match_mode: or`，用 `fields` 数组实现跨字段正则匹配：

```yaml
- conditions:
    - fields: [peer, item]
      regex: 小吃|零食|火锅|串串|餐饮|中餐
```

等价于 `peer 匹配 OR item 匹配`，一条规则覆盖两个字段。

### 5.7 terminal / ignore / flag

- `terminal: true`：命中后停止后续规则
- `ignore: true`：该条记录最终不输出
- `flag: "*"`：完成标记

### 5.8 常见误区

- **`not_empty` 写成 `not_empty: true`** → 正写：`not_empty:`
- **以为 priority 越大越早** → 实际：越大越晚执行
- **以为 tags/links 去重** → 实际：仅追加
- **单条规则里写括号嵌套** → 不支持，拆成多条或用 `in`/`regex`
- **旧配置路径 `/config/`** → 新路径 `config/`（已无斜杠开头）

## 6. mapping 配置

```yaml
date: "交易时间"
payee: "交易对方"
narration: "商品"
amount:
  column: "金额(元)"
  transform: abs                  # 可选 abs / negate

extra_fields:
  peer: "交易对方"
  orderId: "交易单号"
  txType: "交易类型"
  method: "支付方式"

date_formats:
  - "%Y-%m-%d %H:%M:%S"
  - "%Y/%m/%d %H:%M"
```

### 6.0 Mapping 配置推荐写法（人工编写，非大模型生成）

- 我们强烈建议为每个供应商配置 mapping 文件时，将供应商账单里从左往右的所有字段，都在 extra_fields 里从上往下一一对应。
- 这样的 mapping 文件在 importer 生成 beancount 格式账单后，其 metadata 会包含供应商账单文件里的所有字段。
  - extra_fields 上方的字段，会匹配 beancount 标准格式，不会生成 metadata 字段。
  - 举个例子
    - 如果供应商账单包含这样几个字段：交易日期，交易对象，交易类型，金额，备注
    - 那么我们推荐这样配置：`date: "交易日期", payee: "交易对象", amount: "金额", narration: "备注", extra_fields: {date: "交易日期", peer: "交易对象", txType: "交易类型", amount: "金额", note: "备注"}`
    - 请注意
      - 上方的配置中，因标准字段没有 txType，所以跳过，但是我们希望在 beancount 格式账单中出现 txType 字段，所以在 extra_fields 里没有跳过，导致标准字段顺序和 extra_fields 里的顺序不一致。
      - 因为标准字段限定了其英文 key，所以标准字段中的备注，与 extra_fields 里的备注，两个英文 key 值不一致，详见下面的说明
- beancount 标准账单格式在代码中有定义，其英文 metadata 的英文 key 不能改变：`date, flag, payee, narration, tags, links`（详见源代码中的 `Transaction` 结构体，位于 `src/model/transaction/entry.rs`）
- 但是 extra_fields 里的字段，因每个供应商所提供的账单字段不一致，而这里推荐将供应商账单的所有字段都一一对应，所以其英文 key 值可以任意指定，以下是一些推荐的英文 key 值（同一类内可任选其一，建议同一份 mapping 内保持统一风格）：
  - 交易日期/时间类：date, time, datetime, transaction_date, transaction_time, transaction_datetime, trade_date, trade_time, trade_datetime, payTime, pay_time, payment_time
  - 记账日/委托日类：recordDate, record_date, book_date, posting_date, commission_date, order_date, entrust_date
  - 创建/成功时间类：createTime, create_time, created_at, successTime, success_time, completed_at
  - 商品/说明类：item, product, goods, item_name, product_name, goods_name, description, detail, transaction_item, transaction_product, transaction_goods
  - 交易类型类：txType, tx_type, transaction_type, txn_type, type
  - 交易单号类：orderId, order_id, order_no, order_number, transaction_id, transaction_order_id, txn_id, txnId
  - 支付方式类：method, payment_method, pay_method, pay_type, payment_type
  - 交易状态类：status, transaction_status, txn_status, state
  - 交易对象类：peer, transaction_peer, payee, counterparty, transaction_counterparty, peer_name, counterparty_name
  - 对方账号类：peerAccount, peer_account, counterparty_account, payee_account
  - 对方开户行类：peerBank, peer_bank, counterparty_bank, bank_name
  - 商家类：merchantId, merchant_id, merchant, transaction_merchant, merchant_name
  - 商家订单号类：merchantOrderId, merchant_order_id, merchant_order_no, merchant_order_number, transaction_merchant_order_id
  - 金额类：amount, total_amount, amount_total
  - 收入金额类：incomeAmount, income_amount, creditAmount, credit_amount, amount_in, amount_inflow
  - 支出金额类：expenseAmount, expense_amount, debitAmount, debit_amount, amount_out, amount_outflow
  - 订单/实付金额类：orderAmount, order_amount, payAmount, pay_amount, paid_amount
  - 货币类：currency, transaction_currency, currency_code
  - 余额类：balance, transaction_balance, remains, remaining_balance, account_balance
  - 参考类：reference, transaction_reference, ref, reference_no
  - 交易来源类：source, transaction_source, channel, origin
  - 交易分类类：category, transaction_category, classification
  - 交易地点/场所类：location, place, venue, transaction_location, transaction_place
  - 国家/地区类：country, region, transaction_country, transaction_region
  - 市场类：market, transaction_market
  - 账户类：account, transaction_account
  - 证券代码类：symbol, security_code, code, ticker
  - 证券名称类：security_name, security_name_full
  - 成交价格类：unit_price, price, transaction_price, deal_price, trade_price
  - 数量类：quantity, transaction_quantity, shares, volume
  - 成交金额类：transaction_amount, deal_amount, trade_amount
  - 手续费类：fee, commission, commission_fee, fee_amount
  - 税费类：tax, transaction_tax, tax_amount
  - 持仓类：position, current_position, holdings
  - 协议编号类：agreement_number, agreement_id
  - 股东代码类：shareholder_code, shareholder_id
  - 产品账号类：product_account, product_id
  - 备注说明类：note, remark, comment, memo, notes, remarks
    - 推荐将备注类字段规范化，统一表示各个不同渠道来源的备注
    - 例如：所有 note 表示供应商账单中的备注字段，所有 comment 表示审阅本项目生成的账单文件时想起来的相关信息备注
  - 补充说明：importer 输出前会对 metadata key 自动归一化（见 `src/utils/metadata.rs::normalize_metadata_key`），例如 `transaction_type`/`category` → `txType`、`payment_method` → `method`、`transaction_id`/`reference` → `orderId`、`merchant_order_id` → `merchantId`、`payee` → `peer`、`remark`/`memo`/`comment` → `note`，且 `snake_case` 会统一转成 `lowerCamelCase`（`payment_method` → `paymentMethod`）。因此上面的推荐键尽量贴近归一化后的规范键，避免配置的 key 与最终输出的 key 不一致。

### 6.1 详写格式（可选）

```yaml
payee:
  column: "交易对方"
  default: "匿名对手"
  transform: null
  regex_extract: "^(.*?)(\\(|$)"
```

- `column`：来源列名
- `default`：字段为空时的默认值
- `transform`：`abs`/`negate`（数值字段）
- `regex_extract`：正则提取，优先返回第 1 捕获组

### 6.2 其他 mapping 规则

- `extra_fields` 兼容旧 `csv_column -> metadata_key` 格式（新写法为 `metadata_key -> source_column`）
- CSV 输入在启用表头且配置了 mapping 时，可按列名匹配得分恢复错误的 `skip_header_lines`。扫描范围为文件前 80 行，优先选择精确命中映射列名最多的行。XLS/XLSX 继续按现有逻辑在跳过区域内选择映射列名得分最高的表头。配置正确时不改变既有行为。
- 表头自动恢复成功会写入 INFO 日志，包含实际采用的行号和建议配置。恢复失败会返回配置错误，其中包含候选行号和建议的 `skip_header_lines`，便于修正配置。
- metadata key 输出前自动归一化（中→英、非法→哈希）
- 无表头文件（`has_header_row: false`）时，读取层自动生成位置列名 `col_0` ~ `col_255`，mapping 里用这些列名

### 6.3 尾部说明行

部分银行的 XLS/XLSX 导出会在交易数据后附加说明文字，例如 `以上数据仅供参考|具体内容请以柜台为准`。只有整行恰好包含 1 个非空单元格，且该行没有可解析的日期，映射的单一金额列、收入/支出金额列以及常见收入/支出拆分列全部为空时，读取器才会在字段数量和日期校验前静默跳过该行，并只写入 DEBUG 日志。该规则在 strict 和非 strict 模式下相同。

多列但无日期无金额的行也不会被当作说明行。它仍按原有逻辑处理，strict 模式继续报错，非 strict 模式继续记录 warning 并跳过失败记录。带有任何金额值但缺少日期的行同样保留该行为。

### 6.4 标准字段

现金流通用：`date` `amount` `currency` `payee` `narration` `transaction_type` `status` `reference`
证券通用：`symbol` `security_name` `quantity` `unit_price` `fee` `tax`

规则引擎可匹配的字段键：标准键 + `type`（优先读 `extra.type`，否则回退 `transaction_type`）+ 你在 `extra_fields` 里定义的任意 key + 保留扩展键 `peer`/`peerAccount`。

### 6.5 Provider 基线参数

| Provider | skip_header | encoding | delimiter | 货币 | 源列名（关键字段） |
|----------|------------|----------|-----------|------|-------------------|
| icbc | 6 | auto | `,` | CNY | 交易日期/对方户名/记账金额(收入)/记账金额(支出)/记账币种 |
| ccb | 5 | auto | `,` | CNY | 交易日期/摘要/收入/支出/余额 |
| dzccb | 0 | auto | `,` | CNY | 交易日期/摘要/收入/支出/余额 |
| alipay | 23 | auto | `,` | CNY | 交易时间/交易对方/商品/收/支/交易状态/交易类型/交易单号 |
| wechat | 0 | auto | `,` | CNY | 交易时间/交易对方/商品/收/支/交易类型/交易单号/支付方式 |
| jd | 21 | auto | `,` | CNY | 交易时间/商户名称/商品描述/收/支/交易状态/交易类型/订单号 |
| mt | 19 | auto | `,` | CNY | 交易时间/商户名称/订单标题/收/支/交易类型/支付方式 |
| 银河 | 0 | GBK | `\t` | CNY | 交易日期/摘要/发生金额/余额/交易类型 |
| futu | 0 | auto | `,` | USD | 交易日期/交易类型/证券代码/数量/成交价格/成交金额 |

### 6.6 收入/支出分列银行账单

银行账单通常收入金额和支出金额在不同列（非单一金额列）。映射时：

```yaml
income_amount: { column: "收入金额", transform: abs }
expense_amount: { column: "支出金额", transform: abs }
```

两列须同时声明，且不能再配置 `amount`。导入器取非零一侧的绝对值作为 `amount`，方向由非零列决定。显式映射的 `transaction_type`（如“消费”“退款”）保留给规则使用。缺省时以“收入”或“支出”补齐。规则可以通过 `type` 匹配方向，显式配置 `extra_fields.type` 时保留该列的内容。两侧同时非零会报错。工行模板把记账金额和记账币种配对，原币金额不会替代记账金额。

单列金额中允许常见货币前后缀和规范千分位。无法解析的金额、夹杂文字的数字和溢出值都会产生行级错误。

### 6.7 金额与方向的三种映射模式

**模式 A：单金额列 + 明确方向列（最稳）**

```yaml
amount:
  column: "金额"
  transform: abs
transaction_type: "收支类型"
```

**模式 B：收入/支出分列（常见银行格式）** — 可不显式映射 `amount`，由读取层按常见键自动推断（见 §6.6）。

**模式 C：金额永远为正，方向靠文本描述** — 必须映射 `transaction_type` 或 `extra.type`，否则只靠金额符号会误判。

## 7. 账户回退优先级

### 7.1 现金流

- **支出借方：** `rules[].debit_account` → `default.expense_account` → `Expenses:Unknown`
- **支出贷方：** `rules[].credit_account` → `default.asset_account` → 内置兜底
- **收入贷方：** `rules[].credit_account` → `default.income_account` → `Income:Unknown`

### 7.2 证券（完整回退链）

- **券商现金账户：** `rules[].debit/credit_account` → `securities_accounts.cash_account` → 从 `default.asset_account` 推导（`:Securities → :Cash`）→ `Assets:Broker:Cash`
- **fee_account：** `rules[].fee_account` → `securities_accounts.fee_account` → `default.expense_account` → `Expenses:Investing:Fees`
- **pnl_account：** `rules[].pnl_account` → `securities_accounts.pnl_account` → `default.income_account` → `Income:Investing:Capital-Gains`
- **rounding_account：** `rules[].rounding_account` → `securities_accounts.rounding_account` → 从 fee_account 推导 → `Expenses:Investing:Rounding`
- **repo_interest_account：** `securities_accounts.repo_interest_account` → `Income:Investing:Interest`
- **现金收益账户（红利/股息/分红）：** `rules[].credit_account` → `securities_accounts.pnl_account` → `default.income_account` → `Income:Investing:Dividends`；现金腿 `rules[].debit_account` → `securities_accounts.cash_account` → 从 `default.asset_account` 推导

### 7.3 证券场景速查

| 场景 | 持仓变动 | 现金变动 | 差额去向 |
|------|---------|---------|---------|
| 普通买入 | 持仓增加 | 现金减少 | >0→fee, <0→rounding |
| 普通卖出 | 持仓减少 | 现金增加 | >0→pnl, 差额→fee/rounding |
| 逆回购买入 | 持仓增加(面值100/份) | 现金减少 | 差额→fee/rounding |
| 逆回购到期 | 持仓减少 | 现金+利息入账 | 正差额→利息收入 |
| 银证转账 | — | 现金变动 | 仅资产间划转，不涉及 pnl |
| 红利/股息入账 | —（`quantity` 只是享有分红的股数） | 现金增加 | 全额入收益账户，grossPnl/netPnl 写 0 |

交易类型含「红利/股息/分红/派息」（如银河 `红利入账`）时，即使记录带证券代码
与数量也按现金收益处理，不生成持仓分录；`红利再投资`、`送股`、`转增` 不在此列。
证券交易类型非空但无法识别买卖方向时直接报转换错误（不再用金额符号猜测卖出），
需要时请在 rules 中用 `ignore: true` 显式忽略，或反馈补充业务类型。

## 8. 严格模式 (`--strict`)

严格模式拒绝缺少显式映射列、列数异常和转换错误。默认模式对可恢复的行级错误告警并跳过。配置错误、无可用行和转换后零笔交易都会以非零状态退出，已有输出文件保持不变。即使全部记录命中 `ignore: true` 也会触发这项保护。批量导入的命令行 `--strict` 覆盖任务中的 `strict: false`。

### 写出和故障定位

使用 `--strict --log-level info` 并将 `-o` 指向新的检查文件。按下面的顺序核对日志，避免直接重跑覆盖已有账本。

| 日志线索 | 首先检查 |
|---|---|
| `batch`、`task`、`provider`、`source` | 定位出错任务与账单，确认路径和来源 |
| `stage=config`、`stage=read` | 检查 YAML 字段、实际表头、编码、说明行和映射列名 |
| `line`、`stage=transform` | 回看源文件行号，核对方向、金额、成交数量和单价 |
| `stage=inventory`、`stage=pnl` | 检查历史持仓、成本与成交币种、是否缺少前期买入 |
| `stage=reserve` | 查看同名 `.importing` 是否仍由其他进程写入。确认进程已退出后，先将残留文件移到其他目录保存 |
| `stage=write`、`stage=sync`、`stage=commit` | 检查剩余空间、目录权限与文件占用，确认旧文件仍可读取 |

批量导入先解析所有任务的 YAML 配置和映射，任一任务的 YAML 无法解析时不会替换任何目标。账单表头与业务数据在各任务执行时校验。映射引用的同名列有歧义时会报错，未使用的重复列会被忽略并记录告警。

每个输出文件在同目录独占创建临时文件，写完并同步后再替换目标。多个批量任务不能指向同一个输出文件。批次中已提交的其他文件不会自动回滚。标准输出无法回滚，建议用 `-o` 写入正式账本。

## 9. 日志故障排查

| 日志内容 | 可能原因 | 检查 |
|---------|---------|------|
| `Failed to parse` | 文件编码/格式异常 | 文件是否损坏，encoding 是否匹配 |
| `No field mapping found` | mapping 路径错误 | mapping 文件是否存在、路径是否正确 |
| `Invalid budgets YAML` | YAML 语法错误 | 缩进是否一致，逗号是否缺失 |
| `Unknown provider` | provider 名拼写错误 | `-p` 参数是否与注册名一致 |
| `...records parsed` 之后无输出 | 所有记录均被规则忽略 | 检查 ignore 规则、mapping 字段映射 |
| `stage=transform provider=… imported=X ignored=Y failed=Z` | 存在失败或忽略记录 | 非 strict 下 Y/Z 不为 0 需人工检查 |

调试命令：

```bash
cargo run -- -p alipay -s data.csv -c config.yml --log-level info
```

## 10. 最佳实践

### 10.1 选场景

| 场景 | 特征 | 需要的文件 |
|------|------|----------|
| A. 银行 / 第三方支付 | CSV，消费+收入流水 | `provider.yml` + `mapping.yml` |
| B. 证券（券商） | XLSX/CSV，有买卖持仓 | A 全部 + `securities_accounts` |

### 10.2 最小可用配置

现金流（场景 A）：

```yaml
# config/alipay.yml
name: alipay
mapping_file: mapping/third_party/alipay.yml

default:
  asset_account: Assets:Digital:Alipay:Balance
  expense_account: Expenses:Unknown
  income_account: Income:Unknown
  currency: CNY

tabular_options: { delimiter: ",", flexible: true, encoding: auto }
skip_header_lines: 23
has_header_row: true
rules: []
```

```yaml
# mapping/third_party/alipay.yml（最小必填 4 列）
date: "交易时间"
payee: "交易对方"
narration: "商品"
amount: { column: "金额(元)", transform: abs }
```

证券（场景 B）在 A 的基础上增加：

```yaml
securities_accounts:
  cash_account: Assets:Broker:Galaxy:Cash
  fee_account: Expenses:Broker:Fee
  pnl_account: Income:Broker:PnL
  rounding_account: Expenses:Broker:Rounding
```

### 10.3 规则调试策略

- 新规则从高 priority 开始，确认正确后调低
- 用 `terminal: true` 精确拦截特殊交易，防止被后续规则污染
- 用 `--log-level debug` 看每条规则命中情况
- 用 `--strict` 保证坏行直接报错而不是静默跳过

### 10.4 推荐上线三步

1. 复制 `examples/<category>/<provider>/basic.yml` → 改成自己的账户名
2. 导入一条测试数据：`-p icbc -s testsets/icbc.csv -c config/icbc.yml --log-level info`
3. 看到正确 `.bean` 输出后，逐步加规则覆盖误判（看日志中 `success / ignored / failed` 比例）

### 10.5 发布前检查清单

- [ ] mapping: 日期/金额/交易对方/摘要至少 4 列正确映射
- [ ] provider.yml: 账户名与账本一致（无 typo）
- [ ] 规则：能区分收入/支出，按类别区分消费桶
- [ ] 忽略类：第三方支付已单独导入的 via-bank 支付被忽略
- [ ] 测试数据集 CSV 放到 `testsets/`
- [ ] `examples/<category>/<provider>/` 同步更新 basic + advanced
- [ ] `cargo test --quiet` 通过
- [ ] 至少测试 3 条真实记录的导入输出

## 11. 附录

### 11.1 旧→新字段迁移

| 旧字段或写法 | 新写法 |
|------------|--------|
| `/config/provider.yml` | `config/provider.yml` |
| `default_asset_account` | `default.asset_account` |
| `default_cash_account` | `securities_accounts.cash_account` |
| `default_fee_account` | `securities_accounts.fee_account` |

### 11.2 strict × flexible 组合

| flexible | strict | 行为 |
|----------|--------|------|
| false | — | 列数异常立即报错 |
| true | false | 跳过坏行，继续 |
| true | true | 列数异常仍报错 |
