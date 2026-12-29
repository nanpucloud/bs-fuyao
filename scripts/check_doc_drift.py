#!/usr/bin/env python3
"""对比官方 llms-full.txt 与 src/capabilities.json，提示端点/参数漂移。

用法：
    python3 scripts/check_doc_drift.py            # 端点 + 参数 + 必填标记
    python3 scripts/check_doc_drift.py --fields   # 额外比对响应字段

退出码：0 无漂移或无法联网（跳过）；1 发现漂移。
不参与 cargo test（需要联网）。
"""

from __future__ import annotations

import json
import re
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CAPS = ROOT / "src" / "capabilities.json"
DEFAULT_URL = "https://fuyao.aicubes.cn/llms-full.txt"
CLOSED_MARKERS = ("暂未开放外部接入", "仅供同花顺AI客户端", "仅供同花顺 AI 客户端")
# 文档仍列出但上游已 404 的失效项，不计入漂移。
IGNORE = {"/api/dump/market-dumps/": "上游 404 的失效目录项"}
WRAPPER = {
    "timestamp", "pagination", "window", "total", "pages", "page", "size", "length",
    "date_list", "board_caps", "has_more", "next_cursor", "was_truncated", "next_ctime",
    "stat", "offset", "limit", "top", "item", "items", "list", "data", "boards", "rows",
    "code", "message", "request_id",
}
GET_RE = re.compile(r"GET\s+(/api/[A-Za-z0-9_/{}-]+)")


def fetch(url: str) -> str | None:
    try:
        with urllib.request.urlopen(url, timeout=30) as resp:
            return resp.read().decode("utf-8", "replace")
    except (urllib.error.URLError, TimeoutError, OSError) as exc:
        print(f"跳过：无法获取官方文档（{exc}）")
        return None


def rest_text(text: str) -> str:
    lines = text.splitlines()
    end = next((i for i, line in enumerate(lines) if line.strip() == "# MCP 接入"), len(lines))
    return "\n".join(lines[:end])


def parse_sections(rest: str) -> dict[str, str]:
    """端点 → 该端点小节原文（取最后一次出现的 \u0060GET /api/...\u0060 起算）。"""
    lines = rest.splitlines()
    marks: list[tuple[int, str]] = []
    for i, line in enumerate(lines):
        match = GET_RE.search(line)
        if match:
            marks.append((i, match.group(1)))
    sections: dict[str, str] = {}
    for idx, (line_no, path) in enumerate(marks):
        end = marks[idx + 1][0] if idx + 1 < len(marks) else len(lines)
        sections[path] = "\n".join(lines[line_no:end])
    return sections


def first_table_after(section: str, heading: str) -> list[list[str]]:
    """取小节里含 heading 的标题之后的第一个 markdown 表格。"""
    lines = section.splitlines()
    start = next(
        (i for i, line in enumerate(lines) if line.startswith("##") and heading in line),
        None,
    )
    if start is None:
        return []
    rows: list[list[str]] = []
    for line in lines[start + 1 :]:
        s = line.strip()
        if s.startswith("|") and s.endswith("|"):
            cells = [c.strip() for c in s.strip("|").split("|")]
            if all(re.fullmatch(r":?-{2,}:?", c) for c in cells):
                continue
            rows.append(cells)
        elif rows:
            break
    return rows


def parse_params(section: str) -> dict[str, bool]:
    rows = first_table_after(section, "请求参数")
    if len(rows) < 2:
        return {}
    header = rows[0]
    name_col = next((i for i, h in enumerate(header) if "参数" in h), 0)
    req_col = next((i for i, h in enumerate(header) if "必需" in h or "必填" in h), None)
    out: dict[str, bool] = {}
    for row in rows[1:]:
        if name_col >= len(row):
            continue
        name = row[name_col].strip("\u0060* ")
        if not name or name in ("—", "-", "无"):
            continue
        out[name] = req_col is not None and req_col < len(row) and "是" in row[req_col]
    return out


def parse_fields(section: str) -> set[str]:
    out: set[str] = set()
    for heading in ("返回字段", "响应字段"):
        for row in first_table_after(section, heading)[1:]:
            if not row:
                continue
            name = row[0].strip("\u0060* ")
            if name.startswith("data."):
                name = name[5:]
            parts = name.split("].")
            if len(parts) > 2:
                continue
            leaf = parts[-1].split(".")[-1]
            if leaf and "[]" not in leaf and leaf not in WRAPPER:
                out.add(leaf)
    return out


def can_plugin_supply(param: dict) -> bool:
    """插件能否自行给出该参数值（有默认值、常量或由请求自动生成）。"""
    source = param["source"]
    if source.startswith("const:"):
        return True
    if source.startswith("config."):
        spec = source[7:]
        return "|" in spec and spec.split("|", 1)[1] != ""
    return source not in ("symbol_optional", "symbols_optional")


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    url = args[0] if args else DEFAULT_URL
    check_fields = "--fields" in sys.argv[1:]
    text = fetch(url)
    if text is None:
        return 0
    rest = rest_text(text)
    sections = parse_sections(rest)
    caps = json.loads(CAPS.read_text(encoding="utf-8"))
    plugin = {cap["endpoint"]: cap for cap in caps}
    doc_paths = set(sections)
    plugin_paths = set(plugin)
    drift = False

    print(f"官方文档：{len(doc_paths)} 个 REST 端点；插件能力表：{len(caps)} 条")
    missing = sorted(doc_paths - plugin_paths - set(IGNORE))
    extra = sorted(plugin_paths - doc_paths)
    for path, reason in IGNORE.items():
        if path in doc_paths and path not in plugin_paths:
            print(f"已知忽略：{path}（{reason}）")
    if missing:
        drift = True
        print(f"未登记（文档有、插件无）：{len(missing)}")
        for path in missing:
            print(f"  - {path}")
    if extra:
        drift = True
        print(f"文档已无（插件有、文档无）：{len(extra)}")
        for path in extra:
            print(f"  - {path}")

    for path in sorted(doc_paths & plugin_paths):
        cap = plugin[path]
        if cap["status"] == "not_public":
            continue
        doc_params = parse_params(sections[path])
        by_name = {p["name"]: p for p in cap.get("params") or []}
        doc_only = sorted(set(doc_params) - set(by_name))
        plugin_only = sorted(set(by_name) - set(doc_params))
        if doc_only or plugin_only:
            drift = True
            print(f"参数差异 {cap['id']}：")
            if doc_only:
                print(f"  文档有、插件无：{doc_only}")
            if plugin_only:
                print(f"  插件有、文档无：{plugin_only}")
        unmarked = sorted(
            name
            for name, required in doc_params.items()
            if required and name in by_name and not by_name[name].get("required")
            and not can_plugin_supply(by_name[name])
        )
        if unmarked:
            drift = True
            print(f"必填参数未标记 {cap['id']}：{unmarked}")
        if check_fields:
            doc_fields = parse_fields(sections[path])
            rows = cap.get("rows") or {}
            mapped = set(rows.get("text_fields") or []) | set(rows.get("fields") or []) | {
                rows.get("symbol"), rows.get("time"), rows.get("value")
            }
            mapped |= {group["list_key"] for group in rows.get("extra_groups") or []}
            missing_fields = sorted(doc_fields - mapped)
            if missing_fields:
                drift = True
                print(f"字段未映射 {cap['id']}：{missing_fields}")

    if not any(marker in rest for marker in CLOSED_MARKERS):
        for path in sorted(plugin_paths & doc_paths):
            cap = plugin[path]
            if cap["status"] == "not_public":
                drift = True
                print(f"可能已开放 {cap['id']}：文档已无「暂未开放外部接入」字样，请复核")

    if not drift:
        print("无漂移：端点、参数与能力表一致")
        return 0
    print("发现漂移：请对照更新 src/capabilities.json 并重新生成 docs/能力映射-v1.md")
    return 1


if __name__ == "__main__":
    raise SystemExit(main())
