# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### 导入正确性和兼容性

- 保留旧版 YAML 扩展键兼容性。银河规则中的 `action.repo_interest_account` 占位键仍被忽略。批量导入先解析整批配置，再逐项写出。
- 全部记录都被规则忽略时退出失败并保留旧文件。未引用的重复表头仅告警，收支分列不覆盖显式业务类型。
- 正则捕获组现在保留可选分组的位置。未匹配的组替换为空字符串，后面的分组不再向前移位。

- 银行收支分列显式配置，工行使用记账金额和记账币种。映射在处理行之前校验，数值解析拒绝夹杂非法字符的输入。
- 证券按源时间处理同日成交，未配置历史账本也会匹配本批 FIFO。手续费从原始交易取值，规则生成的展示字段不参与收益计算。
- 输出改为同目录独占写入并替换，批量任务拒绝重名输出。严格模式、配置校验和失败行为见 CONFIGURATION.md。
- Rust 调用方需要迁移。ProviderConfig.output 使用 OutputOverrides，通过 resolve(&global.output) 生成 OutputConfig。RawRecord 增加源行号与时间，建议用 Default 构造。Transaction 使用 Transaction::new 和 builder 方法。使用 std::path::Path::with_added_extension 需要 Rust 1.91 或更新版本。


### Added
- Release `aarch64-unknown-linux-musl` 静态二进制，供 ARM64 Linux 容器使用
- `testsets/config/` 与 `testsets/mapping/` 回归专用配置：白盒数据集不再依赖发布模板
- `tests/e2e_testsets.rs` 端到端回归：严格模式跑通六家现金流供应商，断言交易条数、方向分录、金额清洗与元数据

### Fixed
- 白盒数据集与配置漂移导致 wechat/jd/mt/icbc/ccb 在严格模式下 0 条成功（skip_header_lines 与列名不匹配）
- CSV 表头行与 `skip_header_lines` 不一致时，自动扫描文件前 80 行并按 mapping 列名命中数恢复表头。INFO 日志记录采用的行号，找不到候选时返回候选行号和建议配置。
- 建设银行等银行表格中恰好只有一个非空单元格、无日期且无任何金额的尾部说明行，在 strict 和非 strict 模式静默跳过并记录 DEBUG。多列坏行以及带金额但缺日期的记录继续按原有规则报错或 warning。
- 银河「红利入账」被当成 0 元卖出：带证券代码的现金收益现在按现金收益记账（借券商现金、贷收益账户，grossPnl/netPnl=0），不再冲减持仓；无法识别买卖方向的非空业务类型改为显式报错，不再用金额符号猜测

### Changed
- 全仓 `cargo fmt` 格式化，`cargo fmt --check` 重新通过

## [0.3.0] - 2026-08-31

### Added
- `inventory_seed_exclude_dirs` 配置项：seed 目录扫描时跳过的目录名列表（默认 `["tmp"]`），替代硬编码的 tmp 排除

## [0.2.3] - 2026-08-31

### Fixed
- seed 扫描跳过 tmp 暂存目录，避免输出副本导致 lot 重复注册（逆回购赎回匹配到错误日期）

## [0.2.2] - 2026-08-31

### Fixed
- 份额分拆新份额成本从已移除旧份额推算，不再依赖数据源缺失的 netPnl 字段（银河证券对账单无此列）

## [0.2.1] - 2026-08-31

### Fixed
- seed 库存按当前批次最早交易日截断，避免扫描到当前批次自身输出文件造成自引用与 FIFO lot 错配
- seed 目录扫描按路径排序，保证跨月 lot 按时间序回放

## [0.2.0] - 2026-07-17

### Added
- `--batch` 批量导入模式，一次跑完当月全部 provider
- 规则引擎 `fields` 数组语法，一条条件匹配多个字段
- 规则引擎正则捕获组替换 `{1}` `{2}`
- extract_fund_product.py 从 budget-tool 迁移，支持 `--prefix` 参数

### Changed
- 架构重构：消除双轨错误、Pipeline 流水线化、Provider 解耦
- 规则分层策略：payment method → category 两层分离
- Mapping 加载回退链：CLI `--mapping` → `mapping_file` → 分层路径 → 内嵌
- `source` metadata 统一使用 `display_name()`

### Docs
- 重写 README + 新增 QUICKSTART.md + CONTRIBUTING.md
- 精简 docs/，1850 行 → 500 行核心文档

## [0.1.0] - 2026-05-07

### Added
- Initial public version.
