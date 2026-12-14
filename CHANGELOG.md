# 更新日志

格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，
版本遵循 [SemVer 2.0.0](https://semver.org/lang/zh-CN/)。版本策略见 `docs/版本策略-v1.md`。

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
