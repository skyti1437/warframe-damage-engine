"""校验各平台的候选运行包并生成 release-rust.json。"""

import json
import os
from pathlib import Path

from tools.package_rust_bundle import BINARY, PLATFORMS, binary_name_for, file_sha256, json_bytes


def assemble_release(artifacts: Path, ref: str) -> dict:
    identity_keys = ("runtime", "fingerprint", "runtimeDigest", "dataVersion", "upstream")
    assets = {}
    identity = None
    for platform in PLATFORMS:
        prefix = f"portable-rust-{platform}"
        artifact = artifacts / prefix
        metadata = json.loads((artifact / "metadata.json").read_bytes())
        if metadata["platform"] != platform or metadata["name"] != f"{prefix}.zip":
            raise ValueError(f"Invalid platform metadata for {platform}")
        if metadata["binary"] != binary_name_for(platform):
            raise ValueError(f"Invalid binary for {platform}")
        bundle = artifact / metadata["name"]
        if metadata["sha256"] != file_sha256(bundle) or metadata["size"] != bundle.stat().st_size:
            raise ValueError(f"Invalid bundle hash or size for {platform}")
        current = {key: metadata[key] for key in identity_keys}
        if identity is not None and current != identity:
            raise ValueError(f"Bundle identity mismatch for {platform}")
        identity = current
        assets[platform] = metadata

    fingerprint = identity.pop("fingerprint")
    tag = ref.removeprefix("refs/tags/")
    if not tag.startswith("portable-rust-"):
        tag = f"portable-rust-{fingerprint}"
    # v1.3.8 从顶层读取 Unix 可执行文件名。
    return dict(identity, binary=BINARY, tag=tag, engineFingerprint=fingerprint, assets=assets)


if __name__ == "__main__":
    release = assemble_release(Path("artifacts"), os.environ["GITHUB_REF"])
    Path("release-rust.json").write_bytes(json_bytes(release))
