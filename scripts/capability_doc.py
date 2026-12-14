#!/usr/bin/env python3
"""从 src/capabilities.rs 生成 docs/能力映射-v1.md；注册表是唯一真源。

用法：python3 scripts/capability_doc.py
"""

from __future__ import annotations

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SOURCE = ROOT / "src" / "capabilities.rs"
TARGET = ROOT / "docs" / "能力映射-v1.md"

STATUS_LABEL = {
    "I": "已实现",
    "P": "待接入",
    "N": "客户端专属",
}

DOMAIN_ORDER = [
    "Daily",
    "CorporateAction",
    "Tick",
    "Fundamental",
    "Fx",
    "Macro",
    "Market",
    "Index",
    "SpecialData",
    "Meta",
    "Fund",
    "Futures",
    "Options",
    "News",
    "HkIpo",
    "Dump",
]

NOTES = {
    "a-share/prices/historical": "单码日线；`date_ms` + `close_price`，PIT 过滤",
    "A_SHARE_CORPORATE_ACTIONS_ADJUSTMENT_FACTORS": "单码；`ex_date_ms` + `dividend_per_share`",
    "a-share/prices/historical-batch": "多码批量，最多 10 个",
    "a-share/prices/snapshot": "行情快照，非时序",
}


def const_ids(source: str) -> dict[str, str]:
    return dict(re.findall(r'pub const (\w+): &str = "([^"]+)";', source))


def parse_capabilities(source: str) -> list[dict[str, str]]:
    """解析 `cap(id, endpoint, D::Domain, Status)` 调用；id 支持常量名或字符串。"""
    constants = const_ids(source)
    body = source[source.index("CAPABILITIES: &[Capability] = &["):]
    body = body[: body.index("];")]
    pattern = re.compile(
        r"cap\(\s*"
        r'(?P<id>\w+|"[^"]+")\s*,\s*'
        r'"(?P<endpoint>[^"]+)"\s*,\s*'
        r"D::(?P<domain>\w+)\s*,\s*"
        r"(?P<status>[IPN])\s*,?\s*\)",
        re.S,
    )
    rows = []
    for match in pattern.finditer(body):
        raw_id = match.group("id")
        cap_id = constants.get(raw_id, raw_id.strip('"'))
        rows.append(
            {
                "id": cap_id,
                "const": raw_id if raw_id in constants else None,
                "endpoint": match.group("endpoint"),
                "domain": match.group("domain"),
                "status": match.group("status"),
            }
        )
    return rows


def domain_label(domain: str) -> str:
    mapping = {
        "Daily": "daily",
        "CorporateAction": "corporate_action",
        "Tick": "tick",
        "Fundamental": "fundamental",
        "Fx": "fx",
        "Macro": "macro",
        "Market": "market",
        "Index": "index",
        "SpecialData": "special_data",
        "Meta": "meta",
        "Fund": "fund",
        "Futures": "futures",
        "Options": "options",
        "News": "news",
        "HkIpo": "hk_ipo",
        "Dump": "dump",
    }
    return mapping.get(domain, domain)


def note_for(row: dict[str, str]) -> str:
    key = row.get("const") or row["id"]
    if key in NOTES:
        return NOTES[key]
    if row["status"] == "N":
        return "官方标注「暂未开放外部接入」，只登记、不请求"
    if row["domain"] in {"Daily", "CorporateAction", "Tick", "Fundamental", "Fx", "Macro"}:
        return "阶段 1 接入；内核六域"
    return "需内核扩域或横截面通道（阶段 2）"


def render(rows: list[dict[str, str]]) -> str:
    total = len(rows)
    public = sum(1 for row in rows if row["status"] != "N")
    implemented = sum(1 for row in rows if row["status"] == "I")
    client_only = total - public

    lines = [
        "# fuyao 能力映射 v1",
        "",
        "> 本文件由 `scripts/capability_doc.py` 从 `src/capabilities.rs` 生成，不要手改。",
        "> 来源：[fuyao llms-full.txt](https://fuyao.aicubes.cn/llms-full.txt)（2026-12 快照）。",
        "",
        f"共 {total} 个端点：公开 {public} 个（已实现 {implemented} 个，待接入 {public - implemented} 个），"
        f"同花顺客户端专属 {client_only} 个。",
        "",
        "状态说明：",
        "",
        "- **已实现**：参数与行提取已落地，可执行；",
        "- **待接入**：公开端点，已登记契约位置，调用返回 `fuyao.capability_pending`；",
        "- **客户端专属**：官方标注「仅供同花顺 AI 客户端 / 暂未开放外部接入」，"
        "调用返回 `fuyao.capability_not_public`，不发起请求。",
        "",
        "| 能力 id | 端点 | 归属域 | 状态 | 备注 |",
        "|---|---|---|---|---|",
    ]
    for domain in DOMAIN_ORDER:
        group = [row for row in rows if row["domain"] == domain]
        if not group:
            continue
        lines.append(
            f"| **{domain_label(domain)}** | | | | {len(group)} 个端点 |"
        )
        for row in group:
            lines.append(
                f"| `{row['id']}` | `{row['endpoint']}` | {domain_label(row['domain'])} "
                f"| {STATUS_LABEL[row['status']]} | {note_for(row)} |"
            )
    lines.append("")
    lines.append("## 接入顺序")
    lines.append("")
    lines.append("1. **阶段 0（当前）**：能力树 + 注册表；公开端点全部登记，仅日线与除复权可执行。")
    lines.append("2. **阶段 1**：内核行契约支持多字段后，接入六域内其余公开端点。")
    lines.append("3. **阶段 2**：内核扩域或提供横截面通道后，接入基金、期货、期权、资讯、港股打新等。")
    lines.append("")
    return "\n".join(lines)


def main() -> None:
    source = SOURCE.read_text(encoding="utf-8")
    rows = parse_capabilities(source)
    if not rows:
        raise SystemExit("未从 src/capabilities.rs 解析到任何能力")
    TARGET.write_text(render(rows), encoding="utf-8")
    print(f"已生成 {TARGET.relative_to(ROOT)}（{len(rows)} 条）")


if __name__ == "__main__":
    main()
