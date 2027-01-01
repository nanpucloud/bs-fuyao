# bs-fuyao-engine

铂书（boshu）扶摇（fuyao.aicubes.cn）数据源引擎：一个 Rust 单二进制，JSON stdin/stdout 进出，
目标形态是铂书插件的 **compiled 泳道**（`abi: "compiled"`）。

## 现在能做什么

| 项 | 状态 |
|---|---|
| HTTP 引擎（GET + `X-api-key` + 信封 + 15 QPS 串行闸 + 可重试码退避） | 已实现，移植自 `protocol-fuyao`（Apache-2.0，见 `NOTICE`） |
| 能力注册表（`src/capabilities.json`，fuyao 全部 130 个 GET 端点） | 已实现，见 `docs/能力映射-v1.md` |
| 铂书 14 个数据域（六域 + B117 八域） | 已实现，每域有默认能力 |
| 公开数据端点（111 个） | 已实现：参数映射 + 行映射（`value` + `fields`） |
| 全市场数据导出 dump（3 个） | 已实现：默认返回下载链接；近 10 交易日日 K 与复权因子支持 `params.download=true` 下载并解析成行 |
| `meta` 检索（2 个） | 已实现 |
| 同花顺客户端专属端点（13 个） | 只登记不请求，调用返回 `fuyao.capability_not_public` |
| 被铂书直接装载 | **可用**（B72 编译型泳道，仅官方档；签名需官方私钥） |

## 协议

一次性模式：stdin 一个 JSON 对象，stdout 一个 JSON 对象。
常驻模式（`mode: "resident"`，`protocol: "boshu-plugin-rpc-v2"`）：按行收发
`{id, action, payload}` / `{id, result|error}`，`action` 支持 `boot`/`read`；进程内
HTTP 连接池与 15 QPS 闸跨请求复用。

请求：

```json
{
  "action": "read",
  "domain": "daily",
  "capability": "a-share/prices/historical",
  "as_of": "2026-12-11T15:00:00",
  "symbols": ["600519.SH"],
  "config": {
    "base_url": "https://fuyao.aicubes.cn",
    "api_key_env": "BOSHU_FUYAO_API_KEY",
    "lookback_days": 5,
    "adjust": "forward",
    "min_interval_ms": 66,
    "backoff_ms": 1000,
    "params": {}
  }
}
```

`capability` 可省略：省略时取所属域的默认能力。完整能力树（14 域、每个端点的参数与行映射）
见 [`docs/能力映射-v1.md`](docs/能力映射-v1.md)。端点需要的额外参数（如 `period`、`status`、
`date`、`tag_id`）放在 `config.params`，键值原样进 query。

成功（退出码 0）：

```json
{"rows": [{"symbol": "600519.SH", "value": 10.5, "event_time": "2026-12-10T00:00:00",
           "fields": {"open_price": 10.0, "high_price": 10.8, "low_price": 9.9, "volume": 1200}}]}
```

失败（退出码 1）：

```json
{"error": {"code": "fuyao.upstream", "message": "上游调用失败：code=Some(2003) http=Some(200) 无权限"}}
```

稳定错误码：`fuyao.invalid_payload`、`fuyao.invalid_action`、`fuyao.invalid_as_of`、
`fuyao.domain_unsupported`、`fuyao.capability_unknown`、`fuyao.capability_pending`、
`fuyao.capability_not_public`、`fuyao.capability_domain_mismatch`、`fuyao.capability_mapping`、
`fuyao.symbol_count`、`fuyao.missing_api_key`、`fuyao.missing_param`、`fuyao.upstream`、
`fuyao.chunk_failed`、`fuyao.chunk_mismatch`。

约定：

- 单码端点恰好 1 个标的；批量端点 1 个起，超过单片上限（默认 10，能力可单独标注）时
  自动按上限拆片、并发取数（`params.concurrency`，默认 8，范围 1..=16）、按原分片顺序合并；
  每片校验返回组标的都属于该片请求的标的；无标的参数的横截面端点忽略 `symbols`。
- 批量上限：历史 K 线/财务三表 10（上游硬限制）；`fund/market/snapshot` 100；
  `a-share/prices/snapshot` 与 `a-share-index/prices/snapshot` 500（上游受 GET 请求行约 8KB 限制）。
- 全市场快照一次取：`a-share/prices/snapshot` 省略 `symbols`、`params.limit=6000`（`offset=0`），
  实测约 1.2 秒返回全市场 5,580 行；不传 `limit` 时按文档默认 100 分页。
- `a-share/prices/historical-batch` 的 `interval` 默认 `1d`，可用 `config.params.interval` 改为 `1w`/`1mo`。
- `adjust` 默认 `forward`（前复权，铂书统一约定 D-70）；可传 `none`/`backward`；K 线行 `text_fields.adjust` 标注实际口径。
- 限流与重试（对齐官方 CLI）：`code=4001` 按 `message` 区分——`rate_limited` 退避重试、`daily_limited` 停止自动重试；
  HTTP 429/502/503/504 可重试；有 `Retry-After` 头（秒或 HTTP 日期，上限 30 秒）时按它等待，否则指数退避
  （`backoff_ms` 默认 1000，1s/2s/4s，上限 8 秒，含 ±20% 抖动），最多 3 次尝试；`code=4040`（dump 未就绪）、
  `code=2004`（凭据未获授权）返回中文提示。
- `a-share/special-data/dragon-tiger-stock-institution` 默认不传 `range_days`（上游返回 1 日榜与 3 日榜两类记录），
  需要时用 `config.params.range_days=1|3`；`fund/quota/summary` 默认 `tab=["nazhi100"]`（文档示例值）。
- 全市场数据导出（dump）：
  - `a-share/prices/dump-daily-k-10d`（近 10 交易日全市场日 K，约 1MB Parquet）、
    `a-share/corporate-actions/dump-adjustment-factors`（全市场复权因子，约 0.3MB Parquet）：
    默认返回下载链接行；传 `params.download=true` 时下载并解析成数据行（`symbols` 可过滤，
    `params.limit` 默认 1000、最大 100000，`params.offset` 分页，按 `as_of` 做 PIT）。
  - `a-share/prices/dump-daily-k`（10 年全量约 184MB）：仅返回下载链接；`params.download=true` 返回
    `fuyao.dump_too_large`。
  - 3 个能力归属铂书数据域（前两个 `daily`，复权因子 `corporate_action`），铂书可按域调用。
- PIT：只返回 `event_time <= as_of` 的行，`as_of` 按 UTC 解释，上游北京墙钟的事件时点折算为 UTC。
- 横截面数据（涨停池、热榜、龙虎榜、快照）按内核 D-47 把 `event_time` 设为请求的 `as_of`。
- 日期型参数取 `as_of` 的 UTC 日期前缀（与铂书其他插件一致）；交易日毫秒戳（`date_ms`）取该日的上海零点；
  横截面行的 `event_time` 用 `as_of` 的 UTC 时间。
- 仅当日快照端点（能力表标 `current_only`，无日期参数）：`as_of` 的北京自然日不是今天时返回
  `{"rows": [], "notice": "..."}`，不发起请求，避免把今天的数据标成历史日期。
- 行里 `value` 是主数值，其余数值字段进 `fields`；非数值字段（名称、文本）不入行。
- Key 只从环境变量（默认 `BOSHU_FUYAO_API_KEY`）读，**不接受**放在请求体里，也不写 stdout/stderr。

## 构建与测试

```bash
cargo test --offline        # 单测 + 端到端（本地 mock HTTP，不联网）
cargo build --release --offline
./target/release/bs-fuyao-engine <<'EOF'
{"action":"read","domain":"special_data","capability":"a-share/special-data/limit-up-pool","as_of":"2026-12-11","symbols":[]}
EOF
```

release 二进制约 3.9 MB，低于插件包单文件 50 MB 上限。

## 版本管理

- 单一真源是 `Cargo.toml` 的 `version`；`--version`、`manifest.example.json`、`CHANGELOG.md`
  与 git tag 由 `tests/version.rs` 机检，不一致即 `cargo test` 变红。
- 能力树由 `src/capabilities.json` 维护，`docs/能力映射-v1.md` 由 `scripts/capability_doc.py`
  生成；`tests/version.rs` 校验文档与注册表一致。
- 发布用 `scripts/release.sh`（测试 → release 构建 → `dist/` 打包 + `SHA256SUMS` → annotated tag）；
  签名必须离线人工完成，脚本不接触私钥。
- 官方文档漂移检查：`python3 scripts/check_doc_drift.py`（端点/参数/必填标记；`--fields` 追加字段比对）。
  需要联网，不参与 `cargo test`；无法联网时跳过并返回 0。
- 版本规则、兼容矩阵、升级/回滚流程见 `docs/版本策略-v1.md`。

## 接入铂书（B72 已支持）

1. `cargo build --release`，把二进制放进插件包（`bin/` 下），按 `manifest.example.json` 写清单：
   `abi: "compiled"`、`entry: "bin/<engine>"`、`sandbox`、`secrets`（如 `["BOSHU_FUYAO_API_KEY"]`）。
2. 用官方私钥对 **二进制字节** 签名，填 `public_key`/`signature`；公钥必须同时在该用户
   `config/whitelist.json` 的 `allowed` 与 `official` 里。
3. zip 根目录放 `manifest.json`、`bin/<engine>`、`config.schema.json`，在 `/plugins.html`
   或 `POST /api/plugins/install` 安装；`boshu plugins` 应显示 `loaded`。
4. 安装后到 `/plugins.html` 点该插件的「配置」：填接口地址、回看天数等，密钥框里填你
   自己从官方站申请的 Key；保存写 `secrets/plugins/<id>.toml`（0600），只注入该插件，
   页面不会回显 Key。留空表示不修改。
5. 配置面板字段来自本仓库 `config.schema.json`，`manifest.links` 提供「官方文档 / 申请 API Key」链接。

`manifest.example.json` 是示例，`public_key`/`signature` 需用官方密钥补齐。

## 许可

Apache-2.0。移植来源与范围见 `NOTICE`。
