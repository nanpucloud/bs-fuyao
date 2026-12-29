#!/usr/bin/env python3
"""从 src/capabilities.json 生成 docs/能力映射-v1.md；注册表是唯一真源。

用法：python3 scripts/capability_doc.py
"""

from __future__ import annotations

import json
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "src" / "capabilities.json"
TARGET = ROOT / "docs" / "能力映射-v1.md"

STATUS_LABEL = {
    "implemented": "已实现",
    "pending": "待接入",
    "not_public": "客户端专属",
}

DOMAIN_LABEL = {
    "daily": "daily",
    "corporate_action": "corporate_action",
    "tick": "tick",
    "fundamental": "fundamental",
    "fx": "fx",
    "macro": "macro",
    "index": "index",
    "market": "market",
    "special_data": "special_data",
    "meta": "meta",
    "fund": "fund",
    "futures": "futures",
    "options": "options",
    "news": "news",
    "hk_ipo": "hk_ipo",
    "dump": "dump",
}

DOMAIN_ORDER = [
    "daily",
    "corporate_action",
    "tick",
    "fundamental",
    "fx",
    "macro",
    "index",
    "market",
    "special_data",
    "news",
    "fund",
    "futures",
    "options",
    "hk_ipo",
    "meta",
    "dump",
]


def note_for(cap: dict) -> str:
    status = cap["status"]
    if status == "not_public":
        return "官方标注「暂未开放外部接入」，只登记、不请求"
    if status == "pending":
        return "非数据域：meta 检索 / dump 下载走独立 action（阶段 3）"
    rows = cap.get("rows") or {}
    kind = rows.get("kind", "")
    value = rows.get("value", "")
    fields = rows.get("fields") or []
    value_text = "存在即 1.0" if value == "presence" else value
    suffix = f" + {len(fields)} 个附加字段" if fields else ""
    note = f"{kind}；主值 `{value_text}`{suffix}"
    required = [p["name"] for p in cap.get("params") or [] if p.get("required")]
    if required:
        note += "；必填参数：" + "、".join(f"`{name}`" for name in required)
    if cap.get("current_only"):
        note += "；仅当前快照（历史 as_of 返回空行 + notice）"
    return note


def render(caps: list[dict]) -> str:
    total = len(caps)
    public = sum(1 for cap in caps if cap["status"] != "not_public")
    implemented = sum(1 for cap in caps if cap["status"] == "implemented")
    pending = sum(1 for cap in caps if cap["status"] == "pending")
    client_only = total - public

    lines = [
        "# fuyao 能力映射 v1",
        "",
        "> 本文件由 `scripts/capability_doc.py` 从 `src/capabilities.json` 生成，不要手改。",
        "> 来源：[fuyao llms-full.txt](https://fuyao.aicubes.cn/llms-full.txt)（2026-12 快照）。",
        "",
        f"共 {total} 个端点：公开 {public} 个（已实现 {implemented} 个，待接入 {pending} 个），"
        f"同花顺客户端专属 {client_only} 个。",
        "",
        "状态说明：",
        "",
        "- **已实现**：参数与行映射已落地，可执行；",
        "- **待接入**：非数据域端点（meta 检索 / dump 下载），调用返回 `fuyao.capability_pending`；",
        "- **客户端专属**：官方标注「仅供同花顺 AI 客户端 / 暂未开放外部接入」，"
        "调用返回 `fuyao.capability_not_public`，不发起请求。",
        "",
        "行映射约定：`event_time` 统一为 `YYYY-MM-DDTHH:MM:SS`（UTC，上游北京墙钟已折算）；"
        "横截面数据（涨停池、热榜、龙虎榜、快照）用请求的 `as_of`；"
        "`value` 是主数值字段，其余数值进 `fields`，非数值字段不入行。",
        "",
        "| 能力 id | 端点 | 归属域 | 状态 | 行映射 / 备注 |",
        "|---|---|---|---|---|",
    ]
    for domain in DOMAIN_ORDER:
        group = [cap for cap in caps if cap["domain"] == domain]
        if not group:
            continue
        lines.append(
            f"| **{DOMAIN_LABEL[domain]}** | | | | {len(group)} 个端点 |"
        )
        for cap in group:
            lines.append(
                f"| `{cap['id']}` | `{cap['endpoint']}` | {DOMAIN_LABEL[cap['domain']]} "
                f"| {STATUS_LABEL[cap['status']]} | {note_for(cap)} |"
            )
    lines.append("")
    lines.append("## 接入顺序")
    lines.append("")
    lines.append("1. **阶段 0（已完成）**：能力树 + 注册表。")
    lines.append("2. **阶段 1（已完成）**：内核 14 域与 `fields` 行契约落地；插件接入全部公开数据端点。")
    lines.append("3. **阶段 2（待定）**：`meta` 检索与 `dump` 下载做成独立 action，不走 `read`。")
    lines.append("")
    return "\n".join(lines)


def main() -> None:
    caps = json.loads(SOURCE.read_text(encoding="utf-8"))
    if not caps:
        raise SystemExit("能力表为空")
    TARGET.write_text(render(caps), encoding="utf-8")
    print(f"已生成 {TARGET.relative_to(ROOT)}（{len(caps)} 条）")


if __name__ == "__main__":
    main()
