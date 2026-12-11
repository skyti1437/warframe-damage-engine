"""Package and verify standalone Rust runtime bundles."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import stat
import subprocess
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
PLATFORMS = ("darwin-arm64", "linux-x86_64", "linux-arm64", "windows-x86_64")
BINARY = "wfcore-server"
RUNTIME = "rust-standalone"
LEGACY_FINGERPRINT = "535ed49f5a51149d"
RUNTIME_DIGEST = "e2aef55bf17e5ade"
FINGERPRINT = RUNTIME_DIGEST
UPSTREAM_HASHES_PATH = ROOT / "tools" / "upstream-data-hashes.json"
SOURCE_LOCK = "data/source-lock.json"
MANIFEST = "manifest.json"
ZIP_TIMESTAMP = (2026, 12, 11, 0, 0, 0)
LOCAL_BUILD_PATH = re.compile(
    rb"(?:/(?:Users|home|root)/[A-Za-z0-9_.-]+/|/(?:private/)?var/folders/"
    rb"|/(?:private/)?tmp/[A-Za-z0-9_.-]+/|[a-z]:[/\\](?:Users|home)[/\\])",
    re.IGNORECASE,
)
EXCLUDED_UPSTREAM = {
    "data/arena/score-identity-baseline.json.gz",
    "data/sources/wiki/stance_data_2026-08-23.lua",
}


def active_data_version() -> str:
    lock = json.loads((ROOT / SOURCE_LOCK).read_text(encoding="utf-8-sig"))
    build = str(lock["activeBuild"])
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,79}", build) or ".." in build:
        raise ValueError(f"Invalid activeBuild in {SOURCE_LOCK}: {build!r}")
    return build


def _upstream_manifest() -> dict:
    return json.loads(UPSTREAM_HASHES_PATH.read_text(encoding="utf-8"))


DATA_VERSION = active_data_version() if (ROOT / SOURCE_LOCK).is_file() else ""
UPSTREAM = str(_upstream_manifest()["upstream"]) if UPSTREAM_HASHES_PATH.is_file() else ""
INCARNON_DEFAULTS = f"data/export/{DATA_VERSION}/incarnon_defaults.json" if DATA_VERSION else ""
FROZEN_DATA_BUNDLE = ROOT / "downloads" / "portable-rust-darwin-arm64.zip"


def native_platform():
    machine = platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(machine, machine)
    return f"{platform.system().lower()}-{arch}"


def safe_relative(name):
    path = PurePosixPath(name)
    if (
        not path.parts
        or path.is_absolute()
        or ".." in path.parts
        or path.as_posix() != name
        or "\\" in name
        or ":" in name
        or any(ord(char) < 32 for char in name)
    ):
        raise ValueError(f"Invalid bundle path: {name!r}")
    return path


def frozen_data_hashes():
    """Return SHA-256 hashes of unchanged upstream data files fetched from UPSTREAM."""
    doc = _upstream_manifest()
    if doc.get("upstream") != UPSTREAM:
        raise ValueError("Upstream revision mismatch in tools/upstream-data-hashes.json")
    raw_files = doc.get("files")
    if not isinstance(raw_files, dict) or not raw_files:
        raise ValueError("Missing files mapping in tools/upstream-data-hashes.json")
    hashes = {}
    for name, digest in sorted(raw_files.items()):
        safe_relative(name)
        if (
            not name.startswith("data/")
            or name.startswith("data/export/")
            or name == SOURCE_LOCK
            or name in EXCLUDED_UPSTREAM
            or not re.fullmatch(r"[0-9a-f]{64}", str(digest))
        ):
            raise ValueError(f"Invalid upstream data entry: {name!r}")
        hashes[name] = str(digest)
    return hashes


def bundled_export_files(build: str | None = None) -> tuple[str, ...]:
    version = build or active_data_version()
    export_root = ROOT / "data" / "export" / version
    files = sorted(f"data/export/{version}/{path.name}" for path in export_root.glob("*.json"))
    if not files or f"data/export/{version}/incarnon_defaults.json" not in files:
        raise ValueError(f"Incomplete export snapshot under data/export/{version}")
    return (SOURCE_LOCK, *files)


def file_sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        while block := stream.read(1024 * 1024):
            digest.update(block)
    return digest.hexdigest()


def require_sha256(name, actual, expected):
    if actual != expected:
        raise ValueError(f"SHA-256 mismatch for {name}: expected {expected}, got {actual}")


def require_clean_payload(name, raw):
    if LOCAL_BUILD_PATH.search(raw):
        raise ValueError(f"{name} contains a local build-machine path; rebuild via release entry point")


def json_bytes(document):
    return (json.dumps(document, ensure_ascii=False, indent=2, sort_keys=True) + "\n").encode("utf-8")


def binary_name_for(target: str) -> str:
    return BINARY + ".exe" if target.startswith("windows-") else BINARY


def local_files_for(target: str):
    return ("LICENSE", "THIRD_PARTY_NOTICES.md", *bundled_export_files(), binary_name_for(target))


def file_mode(name, target):
    return 0o755 if name == binary_name_for(target) else 0o644


def write_bundle(output, binary, target):
    frozen = frozen_data_hashes()
    upstream_files = sorted(frozen.keys())
    files = {}
    for name in upstream_files:
        require_sha256(name, file_sha256(ROOT / name), frozen[name])
        files[name] = frozen[name]

    binary_name = binary_name_for(target)
    payload = {
        name: (binary if name == binary_name else ROOT / name).read_bytes()
        for name in local_files_for(target)
    }
    for name, raw in payload.items():
        safe_relative(name)
        require_clean_payload(name, raw)
        files[name] = hashlib.sha256(raw).hexdigest()
    manifest = {
        "runtime": RUNTIME,
        "binary": binary_name,
        "platform": target,
        "fingerprint": FINGERPRINT,
        "runtimeDigest": RUNTIME_DIGEST,
        "dataVersion": DATA_VERSION,
        "upstream": UPSTREAM,
        "upstreamFiles": upstream_files,
        "files": files,
    }
    payload[MANIFEST] = json_bytes(manifest)
    with zipfile.ZipFile(output, "w") as archive:
        for name, raw in sorted(payload.items()):
            entry = zipfile.ZipInfo(name, ZIP_TIMESTAMP)
            entry.create_system = 3
            entry.external_attr = (stat.S_IFREG | file_mode(name, target)) << 16
            archive.writestr(entry, raw, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    return manifest


def verify_bundle(output, expected_manifest):
    target = expected_manifest["platform"]
    binary_name = binary_name_for(target)
    with tempfile.TemporaryDirectory(prefix="wfcore-verify-") as directory:
        root = Path(directory).resolve()
        with zipfile.ZipFile(output) as archive:
            members = archive.infolist()
            if [member.filename for member in members] != sorted((*local_files_for(target), MANIFEST)):
                raise ValueError("ZIP member list does not match expected bundle files")
            manifest = json.loads(archive.read(MANIFEST))
            if manifest != expected_manifest or manifest["binary"] != binary_name:
                raise ValueError("Bundle manifest.json mismatch")
            for member in members:
                name = member.filename
                dest = root / safe_relative(name)
                mode = file_mode(name, target)
                if member.external_attr >> 16 != (stat.S_IFREG | mode):
                    raise ValueError(f"Unexpected ZIP entry mode for {name}")
                raw = archive.read(member)
                require_clean_payload(name, raw)
                if name != MANIFEST:
                    require_sha256(name, hashlib.sha256(raw).hexdigest(), manifest["files"][name])
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(raw)
                if os.name != "nt":
                    dest.chmod(mode)

        for name in manifest["upstreamFiles"]:
            path = safe_relative(name)
            dest = root / path
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / path, dest)
            require_sha256(name, file_sha256(dest), manifest["files"][name])

        probe = subprocess.run(
            [str(root / binary_name), "--probe"],
            cwd=root,
            capture_output=True,
            encoding="utf-8",
            timeout=60,
        )
        if probe.returncode != 0:
            raise ValueError(f"wfcore-server --probe exited {probe.returncode}: {probe.stderr.strip()}")
        health = json.loads(probe.stdout)
        expected = {
            "ok": True,
            "buildLabel": DATA_VERSION,
            "engineFingerprint": FINGERPRINT,
            "schemaVersion": 3,
        }
        if health != expected or health["ok"] is not True or type(health["schemaVersion"]) is not int:
            raise ValueError(f"wfcore-server --probe mismatch: {health!r}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--platform", choices=PLATFORMS, help="Target platform (defaults to host)")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--output", type=Path, help="Output ZIP path")
    parser.add_argument("--metadata-out", type=Path, help="Optional metadata JSON output path")
    parser.add_argument("--verify", action="store_true", help="Extract, verify hashes, and run --probe")
    args = parser.parse_args()

    host = native_platform()
    target = args.platform or host
    if target not in PLATFORMS:
        parser.error(f"Unsupported host platform {host}; pass --platform")
    if args.verify and target != host:
        parser.error(f"--verify requires host platform match (target {target}, host {host})")

    binary = args.binary or ROOT / "rust/target/release" / binary_name_for(target)
    try:
        output = args.output or Path(tempfile.mkdtemp(prefix="portable-rust-")) / f"portable-rust-{target}.zip"
        destinations = [output, args.metadata_out] if args.metadata_out is not None else [output]
        resolved = {path.resolve() for path in destinations}
        if len(resolved) != len(destinations) or binary.resolve() in resolved:
            raise ValueError("ZIP, metadata, and binary paths must be distinct")

        output.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".package-rust-", dir=output.parent) as staging:
            staged = Path(staging) / output.name
            manifest = write_bundle(staged, binary, target)
            if args.verify:
                verify_bundle(staged, manifest)
            metadata = {key: value for key, value in manifest.items() if key not in {"files", "upstreamFiles"}}
            metadata.update(name=output.name, sha256=file_sha256(staged), size=staged.stat().st_size)
            staged.replace(output)

        if args.metadata_out is not None:
            args.metadata_out.parent.mkdir(parents=True, exist_ok=True)
            args.metadata_out.write_bytes(json_bytes(metadata))
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        parser.exit(1, f"Packaging failed: {error}\n")

    print(f"{output.resolve()} ({metadata['size']} bytes, SHA-256 {metadata['sha256']})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
