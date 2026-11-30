"""将 Rust 独立服务和 Python 扩展构建到 rust/target。"""

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path


WORKSPACE = Path(__file__).resolve().parents[1] / "rust"


def release_build_environment(env: dict[str, str], target: Path) -> dict[str, str]:
    """把构建机路径归一化，保留调用方指定的其他 Rust 编译参数。"""
    env = env.copy()
    encoded = env.get("CARGO_ENCODED_RUSTFLAGS")
    rustflags = (
        [flag for flag in encoded.split("\x1f") if flag]
        if encoded is not None
        else env.get("RUSTFLAGS", "").split()
    )
    home = Path.home()
    roots = (
        (home, "/build/user-data"),
        (Path("/tmp"), "/build/temp"),
        (Path(tempfile.gettempdir()), "/build/temp"),
        (Path(env.get("CARGO_HOME") or home / ".cargo"), "/cargo"),
        (Path(env.get("RUSTUP_HOME") or home / ".rustup"), "/rustup"),
        (WORKSPACE.parent, "/src/warframe-damage-engine"),
        (target, "/build/target"),
    )
    remaps = {
        str(prefix): replacement
        for root, replacement in roots
        for prefix in (root.absolute(), root.resolve())
        if prefix != Path(prefix.anchor)
    }
    # rustc 采用最后一个匹配前缀，具体路径需覆盖父路径。
    rustflags.extend(
        f"--remap-path-prefix={root}={remaps[root]}"
        for root in sorted(remaps, key=len)
    )
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(rustflags)
    return env


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    profile = parser.add_mutually_exclusive_group()
    profile.add_argument("--debug", action="store_true", help="构建调试版")
    profile.add_argument("--release", action="store_true", help="构建发行版（默认）")
    packages = parser.add_mutually_exclusive_group()
    packages.add_argument("--server-only", action="store_true", help="仅构建 Rust 独立服务")
    packages.add_argument("--py-only", action="store_true", help="仅构建 Python 扩展")
    parser.add_argument("--target", help="独立服务的 Rust 目标三元组")
    parser.add_argument("--target-dir", type=Path, default=WORKSPACE / "target")
    parser.add_argument("--offline", action="store_true", help="仅使用本机 Cargo 缓存")
    args = parser.parse_args()
    if args.target and not args.server_only:
        parser.error("--target 需与 --server-only 同用")

    cargo = shutil.which("cargo")
    if cargo is None:
        fallback = Path.home() / ".cargo" / "bin" / ("cargo.exe" if os.name == "nt" else "cargo")
        if fallback.is_file() and os.access(fallback, os.X_OK):
            cargo = str(fallback)
    if cargo is None:
        parser.exit(1, "找不到 cargo，请检查 PATH 和 ~/.cargo/bin。\n")

    target = args.target_dir.resolve()
    target.mkdir(parents=True, exist_ok=True)
    # 构建产物停留在工作区的 target 目录，保持发布目录原样。
    (target / ".gitignore").write_text("*\n", encoding="utf-8")
    flags = ["--locked", "--target-dir", str(target)]
    if args.target:
        flags.extend(("--target", args.target))
    if not args.debug:
        flags.append("--release")
    if args.offline:
        flags.append("--offline")
    env = os.environ.copy()
    env.setdefault("CARGO_BUILD_JOBS", "4")
    if not args.debug:
        env = release_build_environment(env, target)
    profile_dir = target / (args.target or "") / ("debug" if args.debug else "release")

    if not args.py_only:
        command = [cargo, "build", "-p", "wfcore-server", "--bin", "wfcore-server", *flags]
        build = subprocess.run(command, cwd=WORKSPACE, env=env, stderr=subprocess.STDOUT)
        if build.returncode:
            return build.returncode
        windows = "windows" in args.target if args.target else os.name == "nt"
        server = profile_dir / ("wfcore-server.exe" if windows else "wfcore-server")
        print(f"已构建 {server}")

    if not args.server_only:
        command = [cargo, "rustc", "-p", "wfcore-py", "--lib", *flags]
        if sys.platform == "darwin":
            command.extend(["--", "-C", "link-arg=-undefined", "-C", "link-arg=dynamic_lookup"])
        build = subprocess.run(
            command, cwd=WORKSPACE, env=dict(env, PYO3_PYTHON=sys.executable),
            stderr=subprocess.STDOUT,
        )
        if build.returncode:
            return build.returncode
        install_python_extension(profile_dir)
    return 0


def install_python_extension(profile_dir: Path) -> None:
    library = {"win32": "wfcore.dll", "darwin": "libwfcore.dylib"}.get(sys.platform, "libwfcore.so")
    output = profile_dir / ("wfcore.pyd" if os.name == "nt" else "wfcore.so")
    temporary = output.with_name(f".{output.name}.{os.getpid()}")
    try:
        shutil.copyfile(profile_dir / library, temporary)
        try:
            temporary.replace(output)
        except PermissionError:
            if os.name != "nt" or not output.exists():
                raise
            # Windows 中，仍处于加载状态的扩展可以先改名。
            output.rename(output.with_name(f"{output.name}.old-{os.getpid()}"))
            temporary.replace(output)
    finally:
        temporary.unlink(missing_ok=True)
    print(f"已构建 {output}")


if __name__ == "__main__":
    raise SystemExit(main())
