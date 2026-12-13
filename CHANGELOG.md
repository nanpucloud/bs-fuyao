# 更新日志

格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本遵循 [SemVer 2.0.0](https://semver.org/lang/zh-CN/)。版本策略见 `docs/版本策略-v1.md`。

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
