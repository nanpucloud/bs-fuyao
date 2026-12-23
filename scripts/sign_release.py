#!/usr/bin/env python3
"""对发布归档签名：签入口字节 + client 资源/页面声明 + manifest 全量元数据 → 重打包 → 更新 SHA256SUMS。

签名材料口径与铂书内核一致：入口签名覆盖 entry 字节；manifest_signature 覆盖除
signature/manifest_signature 外的全部 manifest 字段（key 排序、无空格 JSON）。

用法（需可 import cryptography 的 Python，例如铂书 venv）：
    /path/to/boshu/.venv/bin/python scripts/sign_release.py --key publisher.pem

默认签 dist/ 下当前版本归档；--zip/--out 可指定输入与输出。
私钥只读，不落盘、不回显内容。
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import sys
import zipfile
from pathlib import Path

from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

ROOT = Path(__file__).resolve().parent.parent
DIST = ROOT / "dist"
MANIFEST = "manifest.json"


def cargo_version() -> str:
    for line in (ROOT / "Cargo.toml").read_text(encoding="utf-8").splitlines():
        if line.startswith("version = "):
            return line.split('"')[1]
    raise SystemExit("Cargo.toml 缺 version")


def load_key(path: Path) -> Ed25519PrivateKey:
    key = serialization.load_pem_private_key(path.read_bytes(), password=None)
    if not isinstance(key, Ed25519PrivateKey):
        raise SystemExit("私钥不是 Ed25519")
    return key


def public_hex(key: Ed25519PrivateKey) -> str:
    raw = key.public_key().public_bytes(
        encoding=serialization.Encoding.Raw,
        format=serialization.PublicFormat.Raw,
    )
    return raw.hex()


def sha256(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def _canonical(payload: dict) -> bytes:
    return json.dumps(payload, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


def manifest_signature_payload(manifest: dict) -> bytes:
    payload = {
        key: value
        for key, value in manifest.items()
        if key not in ("signature", "manifest_signature")
    }
    return _canonical(payload)


def _page_payload(page: dict) -> dict:
    payload = {
        "id": page["id"],
        "title": str(page.get("title", "")).strip(),
        "group": str(page.get("group", "")),
        "order": int(page.get("order", 0)),
    }
    if page.get("surface") is not None:
        payload["surface"] = str(page["surface"])
    return payload


def client_signature_payload(manifest: dict) -> bytes:
    client = manifest["client"]
    commands = sorted(
        (
            {"id": cmd["id"], "title": str(cmd.get("title", "")).strip()}
            for cmd in client.get("commands", [])
        ),
        key=lambda cmd: cmd["id"],
    )
    routes = sorted(
        (
            {
                "id": str(route.get("id") or route["path"]),
                "method": str(route["method"]).upper(),
                "path": route["path"],
                "action": route["action"],
            }
            for route in client.get("routes", [])
        ),
        key=lambda route: (route["method"], route["path"]),
    )
    assets = [
        {"path": item["path"], "type": item["type"], "sha256": item["integrity"][7:]}
        for item in client["assets"]
    ]
    payload = {
        "id": str(manifest.get("id") or ""),
        "entry": client["entry"],
        "assets": assets,
        "slots": sorted(client.get("slots", [])),
        "actions": sorted(client.get("actions", [])),
        "pages": sorted(
            (_page_payload(page) for page in client.get("pages", [])),
            key=lambda page: page["id"],
        ),
        "commands": commands,
        "routes": routes,
        "state": {"max_bytes": int((client.get("state") or {}).get("max_bytes", 65536))},
    }
    return _canonical(payload)


def _refresh_client_integrity(manifest: dict, files: dict[str, bytes]) -> None:
    client = manifest.get("client")
    if not isinstance(client, dict):
        return
    for asset in client.get("assets", []):
        path = asset.get("path")
        if path not in files:
            raise SystemExit(f"client 资源不在归档内：{path!r}")
        digest = base64.b64encode(hashlib.sha256(files[path]).digest()).decode("ascii")
        asset["integrity"] = f"sha256-{digest}"


def sign_archive(source: Path, target: Path, key: Ed25519PrivateKey) -> tuple[str, str, str]:
    with zipfile.ZipFile(source) as bundle:
        infos = bundle.infolist()
        manifest = json.loads(bundle.read(MANIFEST))
        entry = str(manifest.get("entry", ""))
        if not entry or entry not in bundle.namelist():
            raise SystemExit(f"manifest.entry 不在归档内：{entry!r}")
        binary = bundle.read(entry)
        payload = {info.filename: bundle.read(info.filename) for info in infos}

    _refresh_client_integrity(manifest, payload)
    public = public_hex(key)
    signature = key.sign(binary).hex()
    manifest["public_key"] = public
    manifest["signature"] = signature
    if isinstance(manifest.get("client"), dict):
        manifest["client"]["signature"] = key.sign(client_signature_payload(manifest)).hex()
    meta_signature = key.sign(manifest_signature_payload(manifest)).hex()
    manifest["manifest_signature"] = meta_signature
    payload[MANIFEST] = json.dumps(manifest, ensure_ascii=False, indent=2).encode("utf-8")

    temp = target.with_suffix(target.suffix + ".tmp")
    with zipfile.ZipFile(temp, "w") as out:
        for info in infos:
            out.writestr(info, payload[info.filename])
    os.replace(temp, target)
    return public, signature, meta_signature


def update_checksum(archive: Path) -> None:
    sums = DIST / "SHA256SUMS"
    lines: list[str] = []
    if sums.is_file():
        lines = [
            line
            for line in sums.read_text(encoding="utf-8").splitlines()
            if line.split()[-1:] != [archive.name]
        ]
    lines.append(f"{sha256(archive)}  {archive.name}")
    sums.write_text("\n".join(lines) + "\n", encoding="utf-8")


def default_archive() -> Path:
    candidates = (ROOT / "manifest.proposed.json", ROOT / "manifest.example.json")
    manifest = {}
    for path in candidates:
        if path.is_file():
            manifest = json.loads(path.read_text(encoding="utf-8"))
            break
    return DIST / f"{manifest.get('id')}-{cargo_version()}.zip"


def main() -> int:
    parser = argparse.ArgumentParser(description="签数据源插件发布归档")
    parser.add_argument("--key", required=True, help="发布者私钥 PEM")
    parser.add_argument("--zip", default=None, help="输入归档（默认 dist/当前版本.zip）")
    parser.add_argument("--out", default=None, help="输出归档（默认覆盖输入）")
    args = parser.parse_args()

    key = load_key(Path(args.key))
    source = Path(args.zip) if args.zip else default_archive()
    if not source.is_file():
        print(f"缺失归档：{source}")
        return 1
    target = Path(args.out) if args.out else source

    public, signature, meta_signature = sign_archive(source, target, key)
    digest = sha256(target)
    if target.parent.resolve() == DIST.resolve():
        update_checksum(target)

    print(f"public_key: {public}")
    print(f"signature: {signature}")
    print(f"manifest_signature: {meta_signature}")
    print(f"sha256: {digest}")
    print(f"已写入：{target}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
