#!/usr/bin/env python3
"""把 src/capabilities.json 的已实现能力写进 manifest.example.json 的 data_capabilities。

口径：只登记 status == "implemented" 的端点（pending 是非数据域、not_public 是客户端专属），
按 domain 分组；label 暂用能力 id（fuyao 上游没有中文名，翻译需人工确认，不自动编）。
用法：python3 scripts/gen_capabilities.py [--check]
"""

from __future__ import annotations

import json
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CAPS = ROOT / "src" / "capabilities.json"
MANIFEST = ROOT / "manifest.example.json"
CATALOG_DOMAINS = (
    "daily",
    "tick",
    "fundamental",
    "corporate_action",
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
)


def build() -> dict[str, list[dict[str, str]]]:
    caps = json.loads(CAPS.read_text(encoding="utf-8"))
    grouped: dict[str, list[dict[str, str]]] = defaultdict(list)
    for cap in caps:
        if cap.get("status") != "implemented":
            continue
        domain = cap["domain"]
        # meta/dump 不是铂书数据域，只保留在引擎注册表，不进 manifest 数据能力。
        if domain in ("meta", "dump"):
            continue
        if domain not in CATALOG_DOMAINS:
            raise SystemExit(f"能力 {cap['id']} 的域 {domain} 不在铂书域表内")
        grouped[domain].append({"id": cap["id"], "label": cap["id"]})
    return {domain: grouped[domain] for domain in CATALOG_DOMAINS if grouped[domain]}


def main() -> None:
    check = "--check" in sys.argv
    manifest = json.loads(MANIFEST.read_text(encoding="utf-8"))
    caps = build()
    if check:
        if manifest.get("data_capabilities") != caps:
            raise SystemExit("data_capabilities 与 capabilities.json 不一致，请重新生成")
        print("data_capabilities 一致")
        return
    manifest["data_capabilities"] = caps
    MANIFEST.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=4) + "\n", encoding="utf-8"
    )
    total = sum(len(items) for items in caps.values())
    print(f"写入 {total} 个能力，覆盖 {len(caps)} 个域")


if __name__ == "__main__":
    main()
