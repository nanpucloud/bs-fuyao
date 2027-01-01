# 更新日志

格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本遵循 [SemVer 2.0.0](https://semver.org/lang/zh-CN/)。版本策略见 `docs/版本策略-v1.md`。

## [0.13.0] - 2027-01-01

### 变更

- K 线复权口径统一为前复权（铂书约定 D-70）：`adjust` 默认由 `none` 改为 `forward`
  （`a-share/prices/historical` 与 `a-share/prices/historical-batch`；仍可传 `none`/`backward`）。
- 两能力每行 `text_fields.adjust` 标注实际复权口径；`config.schema.json` 默认值与描述同步。

## [0.12.0] - 2027-01-01

### 修复

- `a-share/special-data/dragon-tiger-stock-institution`：`range_days` 默认由 `30` 改为不发送（文档：只能 `1` 或 `3`，
  省略返回 1 日榜与 3 日榜两类记录；此前默认发 30 被上游拒为 `1002 range_days must be 1 or 3`）。
- `fund/quota/summary`：`tab` 默认由 `["remen"]`（不在该端点枚举内，上游静默返回空）改为 `["nazhi100"]`。

### 变更

- 重试对齐官方 CLI：可重试 HTTP 状态扩为 `429/502/503/504`；遵守 `Retry-After` 响应头（秒或 HTTP 日期，上限 30 秒）；
  退避改为指数（默认 `backoff_ms=1000`：1s/2s/4s，上限 8 秒，含 ±20% 抖动）；4xx 非 JSON 响应不再重试。
- 已知错误码中文提示：`code=4040`（dump 数据尚未就绪）、`code=2004`（当前凭据未获该能力授权）。

### 测试

- 新增 `dragon_tiger_institution_omits_range_days_by_default`、`fund_quota_summary_default_tab_is_valid_enum`、
  `retry_after_parses_seconds_and_caps`、`retry_after_parses_http_date`、`known_error_codes_get_hints`、
  `http_502_retries_then_succeeds`、`retry_after_header_is_honored_then_succeeds`、
  `dump_not_ready_code_gets_friendly_message`。

## [0.11.0] - 2027-01-01

### 新增

- 全市场数据导出（dump）落数据：`a-share/prices/dump-daily-k-10d`（近 10 交易日全市场日 K，约 1MB Parquet）
  与 `a-share/corporate-actions/dump-adjustment-factors`（全市场复权因子，约 0.3MB Parquet）支持
  `params.download=true` 下载并解析成铂书规范行；支持 `symbols` 过滤、`params.limit`（默认 1000，最大 100000）
  与 `params.offset` 分页、按 `as_of` 做 PIT。不传 `download` 时仍返回下载链接行。
- 3 个 dump 能力从非数据域 `dump` 迁到铂书数据域：`a-share/prices/dump-daily-k`（10 年全量，仅链接）、
  `a-share/prices/dump-daily-k-10d`、`a-share/corporate-actions/dump-adjustment-factors`；
  `manifest.data_capabilities` 同步登记，铂书可按 `daily` / `corporate_action` 调用。
- 10 年全量 `dump-daily-k`（约 184MB）不支持插件内下载：`params.download=true` 返回 `fuyao.dump_too_large`。
- 新增稳定错误码 `fuyao.dump_too_large`、`fuyao.dump_failed`。

### 测试

- 新增 `tests/dump.rs`：符号过滤、分页、复权因子 PIT 过滤、10 年全量拒绝下载。

## [0.10.0] - 2027-01-01

### 新增

- `fund/market/snapshot` 支持批量代码（文档：`thscode` 可传逗号分隔 1~100 只 ETF/LOF）：参数由单只改为 `symbols`，`max_symbols=100`，超限自动拆片合并。
- `a-share/prices/snapshot` 与 `a-share-index/prices/snapshot` 批量代码上限调到 500（实测上游受 GET 请求行 ~8KB 限制：A 股快照 600 只通过、700 只 HTTP 400；指数快照 500 只通过）。
- `a-share/prices/historical-batch` 的 `interval` 由固定 `1d` 改为可配置（`config.params.interval`，默认 `1d`，支持文档的 `1d`/`1w`/`1mo`）。

### 变更

- 限流口径对齐文档：`code=4001` 按 `message` 区分 `rate_limited`（退避重试）与 `daily_limited`（停止自动重试，返回明确提示）；HTTP 429 也读响应体 message。

### 测试

- 新增 `daily_limited_429_is_not_retried`、`rate_limited_4001_retries_then_succeeds`、
  `fund_snapshot_accepts_batch_and_splits_at_100`、`snapshot_batch_limits_follow_url_budget`、
  `historical_batch_interval_defaults_and_overrides`。

## [0.9.0] - 2027-01-01

### 新增

- 常驻模式（`mode: "resident"`，`protocol: "boshu-plugin-rpc-v2"`）：按行收发 `{id, action, payload}`，
  支持 `boot`/`read`；进程内共享 HTTP 连接池（reqwest 连接复用）与 15 QPS 限速闸，跨请求复用 TLS 连接。
- 批量能力自动拆片：标的数超过单片上限（默认 10，能力可单独标注）时按上限拆片，默认 8 路并发
  （`params.concurrency`，范围 1..=16），结果按原分片顺序合并；每片校验返回组标的都属于该片请求的标的，
  防止上游串码/串包（新增稳定错误码 `fuyao.chunk_failed`、`fuyao.chunk_mismatch`）。
- 接入 jemalloc（Linux gnu），常驻进程大结果释放后空闲页归还系统，降低常驻内存。

### 变更

- 限速闸改为进程级共享并改为「先占时间槽再睡」，并发分片各自拿到互不重叠的槽位，不会扎堆越过 15 QPS。

### 测试

- 新增 `split_symbols_auto_chunks_over_limit`、`validate_symbols_allows_batch_over_limit`、
  `concurrency_defaults_and_clamps`、`validate_chunk_rejects_unrequested_symbol` 单测。

## [0.8.0] - 2026-12-29

### 变更

- 日期参数口径统一为 `as_of` 的 UTC 日期前缀（与铂书 `as_of[:10]` 及其他插件一致）：
  `as_of_date` 不再受 `format_ms` 的“上海零点特判”影响（此前 as_of 恰为 UTC 16:00:00 时会跳成北京日期）；
  `window_start_date`/`window_end_date` 改按 UTC 日期计算；`date_ms`（涨停池/跌停池/炸板池）改用新来源
  `as_of_day_ms`（该 UTC 日期的上海零点毫秒戳），不再传 as_of 瞬时值。
- 横截面行（`time=as_of`）的 `event_time` 改为纯 UTC 格式，不再在 as_of 恰为北京零点时输出名义日期。
- 补标 7 个仅当前快照端点 `current_only`：`fund/portfolio/industry-allocation`、`fund/diagnostics/detail`、
  `a-share/ipo/calendar-list`、`hk-share/ipo/calendar-list`、`hk-share/ipo/issue-detail`、`fund/offerings/list`、
  `a-share/special-data/abnormal-monitor-list`（共 28 个）。
- `current_only` 校验从“time 必须是 as_of”改为“无日期范围参数”（`abnormal-monitor-list` 的 time 是 `start_date_ms`）。

### 回归

- `date_params_use_utc_date_prefix`、`cross_sectional_event_time_is_utc_even_at_beijing_midnight`、
  `current_only_capabilities_have_no_date_scope`。

## [0.7.0] - 2026-12-29

### 新增

- 仅当日快照端点的 PIT 防护：能力表新增 `current_only`（21 个无日期参数的快照/榜单/实时监控/最新净值/下载链接端点已标记）。
  `as_of` 的北京自然日不是今天时，引擎不发请求，直接返回 `{"rows": [], "notice": "..."}`，
  避免把“今天”的快照标成历史 `as_of`（未来数据泄漏）；同一天（含 UTC 跨日但北京同日）正常放行。
- 能力映射文档备注列标出「仅当前快照」；README 补 `notice` 约定。

### 回归

- `current_only_gate_blocks_historical_as_of`、`current_only_capabilities_are_cross_sectional`、
  `historical_as_of_on_current_only_returns_empty_with_notice`；3 个协议测试改用当天 `as_of`。

## [0.6.0] - 2026-12-29

### 新增

- 必填参数本地校验：能力表参数支持 `required: true`（14 个上游必填且插件无默认值的参数已标记），
  发请求前检查缺失/空白并返回新错误码 `fuyao.missing_param`（不再依赖上游 1001）。
- 行组标签：`rows.label` / `extra_groups[].label` 写入 `text_fields["group"]`；
  `dragon-tiger-list` 标 `stock` / `hot_money`，`contract-historical` 标 `position` / `average`。
- 官方文档漂移检查脚本 `scripts/check_doc_drift.py`（端点/参数/必填标记，`--fields` 追加字段比对；不联网时跳过）。
- 能力映射文档备注列标出必填参数；README 补 `fuyao.missing_param` 与漂移脚本说明。

### 回归

- `required_param_missing_is_rejected_locally`、`required_params_use_config_source`、
  `missing_required_param_is_rejected_before_http`、第二组行测试补 `group` 断言。

## [0.5.8] - 2026-12-29

### 修复

- 日期参数格式对齐官方 `yyyy-MM-dd`（此前误用 `yyyyMMdd` 紧凑格式，上游返回 `1002 Invalid parameter format`）：
  `a-share/special-data/hot-stock-rank-trend`、`futures/calendar/trading-schedule`、`futures/positions/contract-historical`、`futures/warehouse-receipts/historical` 的 `start_date`/`end_date` 改为 `window_start_date`/`window_end_date`。
- 回归：`contract_historical_average_item_becomes_second_group` 增加 `start_date` 为 `yyyy-MM-dd` 的断言。

## [0.5.7] - 2026-12-28

### 修复

- 支持同一响应拆出第二组行（`rows.extra_groups`，与主 `rows` 同构，按各自的 `list_key` 展开）：
  - `a-share/special-data/dragon-tiger-list`：`hot_money_items` 拆为游资榜行（`symbol=name`、`value=buying`、`text_fields=rows`）。
  - `futures/positions/contract-historical`：`average_item` 拆为均价行（`symbol=request`、`time=date`、`value=company_long_avg`、`fields=company_short_avg`）。
- 行映射抽出公共 `map_records`，主组与第二组共用字段/文本抽取逻辑。
- 回归：`dragon_tiger_list_hot_money_items_become_second_group`、`contract_historical_average_item_becomes_second_group`、`dragon_tiger_list_emits_hot_money_second_group`、能力表校验第二组字段非空。

## [0.5.6] - 2026-12-28

### 修复

- `news/notice/list` 行时间字段改为 `date`（发布日期；原 `publish_time_ms` 不在官方字段中，行时间会退化为 `as_of`）。
- `a-share/special-data/dragon-tiger-list` 补 `concept_list` 文本字段；`a-share/financials/indicators` 去掉信封字段 `code/message/request_id` 噪音，保留嵌套 `abilities` 为文本 JSON。
- 回归：`notice_list_rows_use_date_and_text_fields`。

## [0.5.5] - 2026-12-28

### 修复

- 补齐缺失端点 `fund/performance/nav-volatility`（批量基金净值波动，最多 20 只，主值 `rsi`）。
- 接入原 6 个待接入端点：`meta/tickers/search`、`meta/tickers/list` 与 3 个 `dump/market-dumps/*/download-url`（主值 `expires_in_seconds`，带出 `presigned_url/presigned_url_expires_at`）；删除上游 404 的 `dump/market-dumps` 目录项。`gen_capabilities.py` 跳过非铂书域的 meta/dump。
- 批量标的限制按官方口径放开：`a-share/auction/snapshot` 100、`anomaly-analysis-stock` 50、`a-share/valuations/snapshot` 100、`a-share-index/prices/snapshot` 与 `ths-index-list-by-stock` 100、`fund/performance/nav-snapshot` 与 `nav-volatility` 20、`company-variety-daily` 5；`fund/performance/drawdowns`、`returns` 支持单只 `thscode` 或多只 `thscodes`（二选一，避免上游 1004）。
- 补齐可选参数：财务表 `start/end`、`a-share/prices/snapshot` `limit/offset`、竞价机会 `warn_types/market/exclude_st/thscodes/sort_by/sort_order`、龙虎榜营业部历史 `min_net_buy_amount/sort_field/sort_dir`、`a-share-index/prices/snapshot` `limit/offset`。
- 默认值对齐官方：`limit-up-pool`/`limit-down-pool`/`limit-break-pool` 的 `size=50` 与 `sort_field`、`hot-stock-list`/`skyrocket-list` `limit=30`、`abnormal-monitor-list` `size=30`、`auction-stock-opportunities` `size=20`、`dragon-tiger-department-history` `size=30`、`fund/holders/detail` `merge_scope=all`、`news/notice/list` `ctime=0`/`classify=all`、`a-share-index/catalog/ths-index-list` `tag=cn_concept`。
- 全端点补齐文档声明的文本/数值字段（85 个端点补文本字段、51 个端点补数值字段）；布尔字段按 0/1 进入数值字段；`fund/quota/list`、`fund/quota/summary` 主值改为 `presence` 并把字符串额度字段移入文本字段；`futures/contracts/main-list` 日期字符串移入文本字段。
- 回归：`nav_volatility_rows_map_rsi`、`meta_tickers_search_rows_carry_text_fields`、`market_dump_download_url_rows_carry_presigned_link`、`batch_symbol_limits_follow_doc_per_capability`、`fund_performance_drawdowns_choose_single_or_batch_param`、`bool_fields_map_to_one_and_zero`、`fund_quota_rows_keep_string_values_as_text`、`meta_tickers_search_maps_rows`、`nav_volatility_rows_map_rsi`、`market_dump_download_url_returns_single_row`、`meta_search_reaches_key_check_not_pending`。

## [0.5.4] - 2026-12-28

### 修复

- `news/topic/hot-list` 行映射：`symbol` 改为 `id`（原 `seq` 不存在）、`time` 改为 `source_created_at`、`fields` 映射 `important_flag/pinned_flag`、`text_fields` 映射 `title/cover/url/type/seo_key/propagation_chain/pin_label/source_created_at/source_updated_at`。
- `normalize_time` 支持 `yyyy-MM-dd HH:MM:SS` 空格格式（北京墙钟折 UTC）。
- 回归：`news_topic_hot_list_rows_carry_id_text_and_source_time`、`news_topic_hot_list_maps_id_text_and_source_time`、`time_strings_normalize_to_contract`。

## [0.5.3] - 2026-12-28

### 修复

- 默认参数越界/非法：`a-share/special-data/abnormal-monitor-list` 的 `state` 默认值改为 `current`（原 `all` 被上游拒绝 1002）、`size` 默认改为 30（原 100 超上限）；`news/topic/hot-list` 的 `limit` 默认改为 10（原 20 超上限 1003）；`news/stock/timeline-list` 的 `offset` 默认改为 `first`（原 `0` 不合首屏约定）。
- `news/anomaly/analysis`：`begin_date/end_date` 改为 `yyyy-MM-dd` 格式来源；`thscode` 改为可选；行映射改为 `symbol=analysis_id`、`time=create_time`，带出 `analysis_content/key_word_list/tag_name/tag_code/link_url` 等文本字段与三个时间数值字段。
- `a-share/special-data/limit-up-ladder`：去掉文档未定义的 `date` 参数；新增 `ladder_rows` 展开 `item[].boards` 六个板位数组为「每只股票一行」（`symbol=thscode`、`value=board_num`、`text_fields=ticker/name`、`fields=sign_level`），并按 `date` 做 PIT 过滤。
- `news/flash/refresh`：行时间字段改为 `create_time_ms`（原 `publish_time_ms` 不存在），补 `title/summary/encoded_url` 文本字段。
- 回归：`fixed_default_params_match_doc_contract`、`news_anomaly_rows_carry_content_id_and_time`、`flash_refresh_rows_carry_text_and_create_time`、`limit_up_ladder_rows_expand_boards`、`news_anomaly_query_uses_hyphen_dates_and_maps_content`、`limit_up_ladder_omits_date_and_expands_boards`。

## [0.5.2] - 2026-12-28

### 修复

- 行映射补 `text_fields`：`a-share/special-data/limit-up-pool` 带出 `limit_up_reason`（此前字段在上游有、被 `rows.text_fields` 空表丢弃）；`a-share/special-data/anomaly-analysis-list` 与 `anomaly-analysis-stock` 带出 `stock_name`/`tag_name`/`analysis_content`/`keyword_list`。
- `rows_for` 文本字段支持数组/对象（转 JSON 字符串），`keyword_list` 等数组字段不再被丢弃。
- 回归：`limit_up_pool_rows_carry_reason_text`、`anomaly_rows_carry_analysis_and_keywords`。
- 清理 clippy `needless_borrow`（测试内 `params_for(&cap, …)` → `params_for(cap, …)`）。

## [0.5.1] - 2026-12-28

### 修复

- 请求顶层 `params` 透传：此前 `Request` 没有 `params` 字段，调用方传的 `params` 被丢弃，只能靠配置里的 `config.params`；现新增顶层 `params` 并优先于 `config.params` 进 query（如 `hot-stock-list-history` 的 `date=yyyy-MM-dd`、`hot-stock-rank-trend` 的 `start_date/end_date`）。
- 补 `request_params_override_config_params` 单测。

## [0.5.0] - 2026-12-27

### 新增

- 引擎行模型加文本字段（`Row.text_fields`，能力清单 `rows.text_fields` 声明原样取哪些字符串），
  与内核单源数据行的 `text_fields` 约定一致；7×24 快讯（`news/flash/list`）声明
  `title`/`summary`/`encoded_url`，并改用它上游真实存在的发布时间字段 `create_time_ms`
  （此前声明的 `publish_time_ms` 上游没有，事件时点一直退化成取数时刻）。

## [0.4.0] - 2026-12-17

- 新增插件专属设置页（`client.pages[].surface = "settings"`）：在插件详情「配置与密钥」与全局设置页「插件设置」中管理密钥与查询配置，使用 `BoshuUi.pluginSettings` 只写密钥/读配置；客户端资源纳入签名。

### 变更（破坏性）

- 事件时点统一折 UTC：`as_of` 按 UTC 解析，`event_time` 输出 UTC；上游北京墙钟的时分秒减 8 小时，纯日期保持 `T00:00:00`。`window` 仍按 Asia/Shanghai 取交易日。
- 行映射文档与 README 同步 UTC 口径；能力清单不变（111 个已实现）。

### 测试

- 更新 `time_strings_normalize_to_contract` 的 UTC 断言；`cargo test --workspace` 全绿。

## [0.3.3] - 2026-12-17

### 修复

- 配置页中文名改为「扶摇」（此前显示 Fuyao 拼音）。

## [0.3.2] - 2026-12-17

### 修复

- `params` 容错：配置页写下的空串（`"params": ""`）按未设置处理，不再整单请求失败。

## [0.3.1] - 2026-12-17

### 修复

- manifest 补 data_capabilities：111 个已实现能力按 11 个域登记（此前清单未声明，装进铂书后能力数为 0）。

## [0.3.0] - 2026-12-14

### 新增

- 14 域覆盖：内核 B116/B117 落地后，插件接入 111 个公开数据端点（六域 + `index` /
  `market` / `special_data` / `news` / `fund` / `futures` / `options` / `hk_ipo`）。
- 多字段行：端点按 `{"value":…, "fields":{…}}` 输出，`value` 为主数值，其余数值进 `fields`；
  横截面数据按 D-47 把 `event_time` 设为请求的 `as_of`。
- 配置新增 `params`：端点可选参数（`period`/`status`/`date`/`tag_id` 等）原样进 query。
- 能力注册表迁移到 `src/capabilities.json`，`docs/能力映射-v1.md` 由脚本从 JSON 生成。
- 错误码新增 `fuyao.capability_mapping`（注册表行映射缺失）。
- 上游 `3002 数据未就绪` 按空结果返回，不再当作调用失败。

### 变更

- `fundamental` 域默认能力改为利润表（无需额外参数即可执行）。
- 单码端点恰好 1 个标的；批量端点 1..=10 个。

### 未支持

- `meta` 检索与 `dump` 下载（6 个端点）保持 `fuyao.capability_pending`，待独立 action。
- 同花顺客户端专属端点（13 个，含高频动向）仍为 `fuyao.capability_not_public`。

### 说明

- `v0.1.0` 的 tag 指向的提交当时 `cargo test` 未通过（清单改名未随提交落地）；该 tag 已推送，按“不改写历史”保留，`v0.2.0` 起为绿色发布基线。

## [0.2.0] - 2026-12-13

### 新增

- 能力注册表（`src/capabilities.rs`）：登记 fuyao 全部 130 个 GET 端点，标注归属域与状态
  （已实现 / 待接入 / 客户端专属），作为能力树的单一真源。
- 请求新增可选字段 `capability`：缺省时取所属域的默认能力；显式指定时校验归属域。
- 新稳定错误码：`fuyao.capability_unknown`、`fuyao.capability_pending`、
  `fuyao.capability_not_public`、`fuyao.capability_domain_mismatch`。
- `docs/能力映射-v1.md`：由 `scripts/capability_doc.py` 从注册表生成，含每个端点的落位与备注。

### 变更

- 清单文件名统一为 `manifest.example.json`，`tests/version.rs` 与 `scripts/release.sh` 同步。
- 客户端专属端点（11 个）只登记不请求，调用返回 `fuyao.capability_not_public`。

### 未支持

- 公开端点中仅 `daily` 与 `corporate_action` 可执行；其余 117 个返回
  `fuyao.capability_pending`，待阶段 1（内核行契约支持多字段）与阶段 2（内核扩域）接入。

## [0.1.0] - 2026-12-13

### 新增

- HTTP 引擎：GET + `X-api-key` + 两步信封 + 15 QPS 串行闸 + 可重试码退避（移植自 protocol-fuyao，Apache-2.0）。
- `daily` 域：`/api/a-share/prices/historical`，单码日线，按 `event_time <= as_of` 做 PIT 过滤。
- `corporate_action` 域：`/api/a-share/corporate-actions/adjustment-factors`。
- compiled 泳道 JSON stdin/stdout 协议，稳定错误码 `fuyao.*`。
- 版本管理：`manifest.proposed.json` 的 `version`/`api` 字段、`--version` 输出、
  `tests/version.rs` 一致性机检、`scripts/release.sh`、CI。

### 未支持

- `tick` / `fundamental` / `fx` 域显式拒绝（`fuyao.domain_unsupported`），不返回假数据。
- 铂书装载：compiled 泳道尚未落地，当前不能被 `/data.html` 选为数据源。
