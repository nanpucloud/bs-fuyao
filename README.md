# bs-fuyao-engine

铂书（boshu）扶摇（fuyao.aicubes.cn）数据源引擎：一个 Rust 单二进制，JSON stdin/stdout 进出，
目标形态是铂书插件的 **compiled 泳道**（`abi: "compiled"`）。

## 现在能做什么

| 项 | 状态 |
|---|---|
| HTTP 引擎（GET + `X-api-key` + 信封 + 15 QPS 串行闸 + 可重试码退避） | 已实现，移植自 `protocol-fuyao`（Apache-2.0，见 `NOTICE`） |
| `daily` 域（`/api/a-share/prices/historical`，单码、日线、PIT 过滤） | 已实现 |
| `corporate_action` 域（`/api/a-share/corporate-actions/adjustment-factors`） | 已实现 |
| `tick` / `fundamental` / `fx` | 显式拒绝（`fuyao.domain_unsupported`），不返回假数据 |
| 被铂书直接装载 | **还不行**：铂书缺 compiled 泳道、数据源 ABI 缺 `symbols`/`config`/密钥通道（见下） |

## 协议

stdin 一个 JSON 对象，stdout 一个 JSON 对象。

请求：

```json
{
  "action": "read",
  "domain": "daily",
  "as_of": "2026-12-11T15:00:00",
  "symbols": ["600519.SH"],
  "config": {
    "base_url": "https://fuyao.aicubes.cn",
    "api_key_env": "BOSHU_FUYAO_API_KEY",
    "lookback_days": 5,
    "adjust": "none",
    "min_interval_ms": 66,
    "backoff_ms": 500
  }
}
```

成功（退出码 0）：

```json
{"rows": [{"symbol": "600519.SH", "value": 10.5, "event_time": "2026-12-10T00:00:00"}]}
```

失败（退出码 1）：

```json
{"error": {"code": "fuyao.upstream", "message": "上游调用失败：code=Some(2003) http=Some(200) 无权限"}}
```

稳定错误码：`fuyao.invalid_payload`、`fuyao.invalid_action`、`fuyao.invalid_as_of`、
`fuyao.domain_unsupported`、`fuyao.symbol_count`、`fuyao.missing_api_key`、`fuyao.upstream`。

约定：

- fuyao 单码约束：一次请求恰好 1 个标的，多标的由调用方拆批；15 QPS 闸在进程内串行。
- PIT：只返回 `event_time <= as_of` 的行，`as_of` 按 `Asia/Shanghai` 解释。
- Key 只从环境变量（默认 `BOSHU_FUYAO_API_KEY`）读，**不接受**放在请求体里，也不写 stdout/stderr。

## 构建与测试

```bash
cargo test --offline        # 6 单测 + 8 端到端（本地 mock HTTP，不联网）
cargo build --release --offline
./target/release/bs-fuyao-engine <<'EOF'
{"action":"read","domain":"tick","as_of":"2026-12-11","symbols":["600519.SH"]}
EOF
```

release 二进制约 3.9 MB，低于插件包单文件 50 MB 上限。

## 版本管理

- 单一真源是 `Cargo.toml` 的 `version`；`--version`、`manifest.proposed.json`、`CHANGELOG.md`
  与 git tag 由 `tests/version.rs` 机检，不一致即 `cargo test` 变红。
- 发布用 `scripts/release.sh`（测试 → release 构建 → `dist/` 打包 + `SHA256SUMS` → annotated tag）；
  签名必须离线人工完成，脚本不接触私钥。
- 版本规则、兼容矩阵、升级/回滚流程见 `docs/版本策略-v1.md`。

## 与铂书的接线（未完成，分两块）

1. **编译型泳道**：`manifest` 用 `abi: "compiled"` + `entry` 指向二进制 + `sandbox` 声明；
   安装器验签覆盖二进制字节，装载器 spawn 二进制并喂 JSON。当前铂书对 `compiled`
   一律 `LANE_UNSUPPORTED`（`src/boshu/plugins/context.py:274`），且安装器只认 `plugin.py`。
2. **数据源 ABI v2**：当前数据页只传 `{action, domain, as_of}`；需要加 `symbols` 与 `config`，
   并给官方编译插件一条密钥通道（建议内核从 secrets 注入环境变量，记为 SEC-4 官方档例外）。

两块落地前，本引擎只能手工跑通，不能被 `/data.html` 选为权威源。
`manifest.proposed.json` 是目标形态的示例，不是当前可安装的清单。

## 许可

Apache-2.0。移植来源与范围见 `NOTICE`。
