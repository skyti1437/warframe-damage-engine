"""验收纯 Rust 运行包的确定性与隔离安装。"""

import errno
import hashlib
from itertools import islice
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from tests.test_phase2a_server import BUILD, FINGERPRINT, GOLDEN, HOST, ROOT, SERVER, free_port, ready_server
from tests.test_phase3b_analyze_matrix import standalone_golden_response
from tools import build_rust_workspace
from tools.package_rust_bundle import LEGACY_FINGERPRINT, PLATFORMS, native_platform, verify_bundle, write_bundle
from tools.summarize_rust_release import assemble_release
from tools.phase0_benchmark_and_record import differences, request_json, stable_response


PACKAGER = ROOT / "tools/package_rust_bundle.py"
LEGACY_BUNDLE = ROOT / "downloads/portable-runtime-mac-arm64.zip"
INCARNON_DEFAULTS = f"data/export/{BUILD}/incarnon_defaults.json"
COMMON_PAYLOAD = {"LICENSE", "THIRD_PARTY_NOTICES.md", INCARNON_DEFAULTS}
LEGACY_PLATFORMS = ("darwin-arm64", "linux-x86_64", "linux-arm64")
HEALTH = {"ok": True, "buildLabel": BUILD, "engineFingerprint": FINGERPRINT, "schemaVersion": 3}
GOLDEN_IDS = {
    "health", "catalog", "simulate-braton-standard", "build-burston-auto-tie",
    "analyze-burston-riven", "matrix-burston-31",
}
ENDPOINTS = {f"/api/{name}" for name in ("health", "catalog", "simulate", "build", "analyze", "trait-matrix")}
TIMEOUT = 300


def sha256_file(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def package(binary, output, *flags, check=True):
    result = subprocess.run(
        [sys.executable, str(PACKAGER), "--binary", str(binary), "--output", str(output), *flags],
        cwd=binary.parent, capture_output=True, encoding="utf-8", timeout=TIMEOUT,
        env=dict(os.environ, PYTHONIOENCODING="utf-8"),
    )
    if check and result.returncode:
        raise AssertionError(f"运行包打包失败（{result.returncode}）\n{result.stderr}")
    return result


class PlatformContractTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="phase4a-contract-")))

    def test_windows_arch_aliases(self):
        self.enterContext(patch("platform.system", return_value="Windows"))
        for machine in ("AMD64", "x86_64"):
            with self.subTest(machine=machine), patch("platform.machine", return_value=machine):
                self.assertEqual(native_platform(), "windows-x86_64")

    def test_server_build_flags(self):
        profile = self.work / "user profile"
        roots = {
            "USERPROFILE": (profile, "/build/user-data"),
            "TEMP": (profile / "temp", "/build/temp"), "TMP": (self.work / "tmp", "/build/temp"),
            "CARGO_HOME": (profile / "cargo", "/cargo"), "RUSTUP_HOME": (profile / "rustup", "/rustup"),
        }
        target = self.work / "target"
        env = {key: str(path) for key, (path, _) in roots.items()}
        env["CARGO_ENCODED_RUSTFLAGS"] = "-C\x1fopt-level=2"
        self.enterContext(patch.dict(os.environ, env))
        self.enterContext(patch("shutil.which", return_value="cargo"))
        self.enterContext(patch("builtins.print"))
        run = self.enterContext(patch("subprocess.run"))
        run.return_value.returncode = 0
        for triple, mode, static in (
            ("x86_64-pc-windows-msvc", "--release", True), ("x86_64-pc-windows-msvc", "--debug", False),
            ("x86_64-unknown-linux-musl", "--release", False), (None, "--release", os.name == "nt"),
        ):
            args = ["build", mode, "--server-only", "--target-dir", str(target)]
            if triple:
                args.extend(("--target", triple))
            with self.subTest(target=triple, mode=mode), patch.object(sys, "argv", args):
                self.assertEqual(build_rust_workspace.main(), 0)
                flags = run.call_args.kwargs["env"]["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
                self.assertEqual(flags[:2], ["-C", "opt-level=2"])
                self.assertEqual("target-feature=+crt-static" in flags, static)
                if static:
                    self.assertEqual(flags[-2:], ["-C", "target-feature=+crt-static"])
                if mode == "--release":
                    for path, replacement in [*roots.values(), (ROOT, "/src/warframe-damage-engine"), (target, "/build/target")]:
                        self.assertIn(f"--remap-path-prefix={path.resolve()}={replacement}", flags)

    def test_rejects_embedded_build_machine_paths(self):
        binary = self.work / "fixture"
        output = self.work / "invalid.zip"
        for fixture in (rb"C:\Users\alice\src\lib.rs", b"/home/alice/src/lib.rs", b"/Users/alice/src/lib.rs"):
            with self.subTest(fixture=fixture):
                binary.write_bytes(b"MZ\0" + fixture)
                result = package(binary, output, "--platform", "windows-x86_64", check=False)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("wfcore-server.exe 含构建机绝对路径", result.stderr)
                self.assertNotIn(fixture.decode(), result.stderr)
                self.assertFalse(output.exists())

    def test_windows_probe_uses_extracted_executable(self):
        bundle = self.work / "windows.zip"
        binary = self.work / "fixture"
        binary.write_bytes(b"MZ\0fixture")
        manifest = write_bundle(bundle, binary, "windows-x86_64")
        with patch("subprocess.run") as probe:
            probe.return_value = subprocess.CompletedProcess([], 0, json.dumps(HEALTH), "")
            verify_bundle(bundle, manifest)
        root = probe.call_args.kwargs["cwd"]
        self.assertTrue(root.is_absolute())
        self.assertEqual(probe.call_args.args[0], [str(root / "wfcore-server.exe"), "--probe"])


class ReleaseManifestTests(unittest.TestCase):
    platforms = (*LEGACY_PLATFORMS, "windows-x86_64")

    @classmethod
    def setUpClass(cls):
        cls.work = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="phase4a-release-")))
        cls.artifacts = cls.work / "artifacts"
        binary = cls.work / "fixture"
        for target in cls.platforms:
            prefix = f"portable-rust-{target}"
            folder = cls.artifacts / prefix
            folder.mkdir(parents=True)
            binary.write_bytes(b"fixture\0" + target.encode("ascii"))
            package(binary, folder / f"{prefix}.zip", "--platform", target, "--metadata-out", str(folder / "metadata.json"))

    def test_platform_zip_members_and_permissions(self):
        self.assertEqual(PLATFORMS, self.platforms)
        for target in self.platforms:
            prefix = f"portable-rust-{target}"
            bundle = self.artifacts / prefix / f"{prefix}.zip"
            payload = b"fixture\0" + target.encode("ascii")
            name = "wfcore-server.exe" if target == "windows-x86_64" else "wfcore-server"
            with self.subTest(platform=target), zipfile.ZipFile(bundle) as archive:
                manifest = json.loads(archive.read("manifest.json"))
                self.assertEqual((manifest["platform"], manifest["binary"]), (target, name))
                self.assertEqual(set(archive.namelist()), COMMON_PAYLOAD | {"manifest.json", name})
                notice = archive.read("THIRD_PARTY_NOTICES.md")
                self.assertEqual(notice, (ROOT / "THIRD_PARTY_NOTICES.md").read_bytes())
                self.assertEqual(manifest["files"]["THIRD_PARTY_NOTICES.md"], hashlib.sha256(notice).hexdigest())
                for phrase in (
                    "ascii 1.1.0", "chunked_transfer 1.5.0", "equivalent 1.0.2", "foldhash 0.2.0",
                    "hashbrown 0.17.1", "httpdate 1.0.3", "indexmap 2.14.2", "itoa 1.0.19", "log 0.4.35",
                    "memchr 2.8.3", "serde 1.0.229", "serde_core 1.0.229", "serde_json 1.0.154",
                    "tiny_http 0.12.0", "zmij 1.0.23", "serde_derive 1.0.229", "proc-macro2 1.0.107",
                    "quote 1.0.47", "syn 3.0.10", "unicode-ident 1.0.27", "Unicode-3.0", "Unicode, Inc.",
                    "Zlib", "Orson Peters", "212b1c45852fef2093dc1374875a9393c55eb4b9",
                    "musl libc", "Rich Felker", "static CRT", "libSystem.B.dylib",
                ):
                    self.assertIn(phrase.encode(), notice)
                self.assertEqual(archive.read(name), payload)
                self.assertEqual(manifest["files"][name], hashlib.sha256(payload).hexdigest())
                for entry in archive.infolist():
                    mode = 0o755 if entry.filename == name else 0o644
                    self.assertEqual(entry.external_attr >> 16, stat.S_IFREG | mode)

    def test_four_platform_release_and_v138_contract(self):
        subprocess.run(
            [sys.executable, "-m", "tools.summarize_rust_release"], cwd=self.work, check=True,
            env=dict(os.environ, PYTHONPATH=str(ROOT), GITHUB_REF="refs/heads/main"),
        )
        release = json.loads((self.work / "release-rust.json").read_bytes())
        published = json.loads((ROOT / "release-rust.json").read_bytes())
        self.assertEqual(release.keys(), published.keys())
        for key in ("runtime", "dataVersion", "upstream"):
            self.assertEqual(release[key], published[key])
        self.assertEqual(release["binary"], "wfcore-server")
        self.assertEqual(release["runtimeDigest"], FINGERPRINT)
        self.assertEqual(release["engineFingerprint"], FINGERPRINT)
        self.assertEqual(release["tag"], f"portable-rust-{FINGERPRINT}")
        self.assertEqual(set(release["assets"]), set(self.platforms))
        self.assertEqual(release["assets"]["windows-x86_64"]["binary"], "wfcore-server.exe")
        for target in LEGACY_PLATFORMS:
            asset = release["assets"][target]
            self.assertEqual(asset.keys(), published["assets"][target].keys())
            with zipfile.ZipFile(self.artifacts / f"portable-rust-{target}" / asset["name"]) as archive:
                self.assertEqual(release["binary"], asset["binary"])
                self.assertEqual(archive.read(release["binary"]), b"fixture\0" + target.encode("ascii"))

    def test_rejects_wrong_binary_or_inconsistent_identity(self):
        for target, key, invalid in (
            ("windows-x86_64", "binary", "wfcore-server"), ("linux-arm64", "binary", "wfcore-server.exe"),
            ("windows-x86_64", "runtimeDigest", "0000000000000000"),
        ):
            with self.subTest(platform=target, field=key):
                metadata_path = self.artifacts / f"portable-rust-{target}" / "metadata.json"
                original = metadata_path.read_bytes()
                metadata = json.loads(original)
                metadata[key] = invalid
                try:
                    metadata_path.write_text(json.dumps(metadata), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "Invalid binary|identity mismatch"):
                        assemble_release(self.artifacts, "refs/heads/main")
                finally:
                    metadata_path.write_bytes(original)


class Phase4aPackagingTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.platform = native_platform()
        if cls.platform not in PLATFORMS:
            raise unittest.SkipTest(f"无独立运行包目标 {cls.platform}")

        work = Path(cls.enterClassContext(tempfile.TemporaryDirectory(prefix="phase4a-")))
        cls.bundle = work / f"portable-rust-{cls.platform}.zip"
        cls.metadata = work / "metadata.json"
        cls.binary = Path(os.environ.get("WFCORE_SERVER_BINARY", SERVER)).resolve()
        cls.binary_name = "wfcore-server.exe" if os.name == "nt" else "wfcore-server"
        cls.payload = COMMON_PAYLOAD | {cls.binary_name}
        cls.zip_names = sorted(cls.payload | {"manifest.json"})
        package(cls.binary, cls.bundle, "--metadata-out", str(cls.metadata), "--verify")
        with zipfile.ZipFile(LEGACY_BUNDLE) as archive:
            cls.legacy = json.loads(archive.read("manifest.json"))
        cls.upstream = sorted(set(cls.legacy["upstreamFiles"]) - {
            "data/arena/score-identity-baseline.json.gz", "data/sources/wiki/stance_data_2026-08-23.lua",
        })

    def test_deterministic_zip_and_metadata(self):
        second = self.bundle.parent / "repeat" / self.bundle.name
        package(self.binary, second, "--platform", self.platform)
        size = self.bundle.stat().st_size
        digest = sha256_file(self.bundle)
        self.assertLess(size, 10_000_000)
        self.assertEqual(sha256_file(second), digest)

        identity = {
            "runtime": "rust-standalone", "binary": self.binary_name, "platform": self.platform,
            "fingerprint": FINGERPRINT, "runtimeDigest": FINGERPRINT, "dataVersion": BUILD,
            "upstream": "d62e4ae56387e241d512dcf9176f3bfd3d426de7",
        }
        metadata = json.loads(self.metadata.read_bytes())
        self.assertEqual(self.legacy["fingerprint"], LEGACY_FINGERPRINT)
        self.assertEqual(metadata, dict(identity, name=self.bundle.name, sha256=digest, size=size))
        with zipfile.ZipFile(self.bundle) as archive:
            self.assertEqual(archive.namelist(), self.zip_names)
            manifest = json.loads(archive.read("manifest.json"))
            self.assertEqual(set(manifest), identity.keys() | {"upstreamFiles", "files"})
            self.assertEqual({key: manifest[key] for key in identity}, identity)
            self.assertNotIn("python", manifest)
            self.assertEqual(len(manifest["upstreamFiles"]), 42)
            self.assertEqual(manifest["upstreamFiles"], self.upstream)
            self.assertEqual(len(manifest["files"]), 46)
            self.assertEqual(set(manifest["files"]), self.payload | set(self.upstream))

            for entry in archive.infolist():
                name = entry.filename
                mode = 0o755 if name == self.binary_name else 0o644
                self.assertEqual(entry.date_time, (2026, 8, 13, 0, 0, 0), name)
                self.assertEqual(entry.compress_type, zipfile.ZIP_DEFLATED, name)
                self.assertEqual(entry.create_system, 3, name)
                self.assertEqual(entry.external_attr >> 16, stat.S_IFREG | mode, name)
                if name in self.payload:
                    self.assertEqual(hashlib.sha256(archive.read(entry)).hexdigest(), manifest["files"][name], name)
                    source = self.binary if name == self.binary_name else ROOT / name
                    self.assertEqual(sha256_file(source), manifest["files"][name], name)
            for name in [*self.upstream, INCARNON_DEFAULTS]:
                self.assertEqual(sha256_file(ROOT / name), self.legacy["files"][name], name)
                self.assertEqual(manifest["files"][name], self.legacy["files"][name], name)
        print(f"{self.bundle.name} {size} bytes，SHA-256 {digest}", flush=True)

    def install(self, directory):
        with zipfile.ZipFile(self.bundle) as archive:
            self.assertEqual(archive.namelist(), self.zip_names)
            manifest = json.loads(archive.read("manifest.json"))
            self.assertEqual(manifest["upstreamFiles"], self.upstream)
            for entry in archive.infolist():
                name = entry.filename
                destination = directory / PurePosixPath(name)
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(archive.read(entry))
                if name != "manifest.json":
                    self.assertEqual(sha256_file(destination), manifest["files"][name], name)

        for name in manifest["upstreamFiles"]:
            path = PurePosixPath(name)
            self.assertTrue(name.startswith("data/") and path.as_posix() == name and ".." not in path.parts)
            self.assertNotIn("\\", name)
            destination = directory / path
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / path, destination)
            self.assertEqual(sha256_file(destination), manifest["files"][name], name)

        if os.name != "nt":
            (directory / self.binary_name).chmod(0o755)
        installed = {path.relative_to(directory).as_posix() for path in directory.rglob("*") if path.is_file()}
        self.assertEqual(installed, set(self.zip_names) | set(self.upstream))
        self.assertFalse(list(directory.rglob("*.py")))
        self.assertFalse((directory / "vendor").exists())

    def probe(self, directory):
        return json.loads(subprocess.check_output([str(directory / self.binary_name), "--probe"], cwd=directory, timeout=TIMEOUT))

    def requests(self, directory, cases):
        try:
            port = free_port()
        except OSError as error:
            if error.errno not in (errno.EACCES, errno.EPERM, errno.EAFNOSUPPORT):
                raise
            print("沙盒禁止监听 TCP，隔离安装改用 --request-batch。", flush=True)
        else:
            print("隔离安装通过 TCP HTTP 验收。", flush=True)
            with ready_server([str(directory / self.binary_name)], port, cwd=directory):
                url = f"http://{HOST}:{port}"
                results = []
                for case in cases:
                    status, response = request_json(url, case)
                    results.append({"id": case["id"], "status": status, "response": response})
                return results

        requests_path = self.bundle.parent / "requests.json"
        requests_path.write_text(json.dumps(cases, ensure_ascii=False, allow_nan=False), encoding="utf-8")
        output = subprocess.check_output(
            [str(directory / self.binary_name), "--request-batch", str(requests_path)], cwd=directory, timeout=TIMEOUT,
        )
        return json.loads(output)

    def test_isolated_probe_and_all_six_endpoints(self):
        with tempfile.TemporaryDirectory(prefix="phase4a-install-") as directory:
            directory = Path(directory).resolve()
            self.install(directory)
            self.assertFalse(list(differences(HEALTH, self.probe(directory))))

            golden = json.loads(GOLDEN.read_bytes())["cases"]
            selected = [entry for entry in golden if entry["id"] in GOLDEN_IDS]
            self.assertEqual({entry["id"] for entry in selected}, GOLDEN_IDS)
            self.assertEqual({entry["path"] for entry in selected}, ENDPOINTS)
            cases = [{key: value for key, value in case.items() if key != "expected"} for case in selected]
            results = self.requests(directory, cases)
            self.assertEqual([row["id"] for row in results], [entry["id"] for entry in selected])
            for entry, result in zip(selected, results, strict=True):
                with self.subTest(case=entry["id"]):
                    actual = {"status": result["status"], "response": stable_response(entry["path"], result["response"])}
                    expected = {"status": entry["expected"]["status"], "response": standalone_golden_response(entry)}
                    if entry["path"] == "/api/analyze":
                        profile = entry["body"].get("profile", "standard")
                        seconds = {"ultra": 35.0, "fast": 45.0, "standard": 90.0, "deep": 240.0}[profile]
                        expected["response"]["searchWork"]["budgetSeconds"] = seconds
                        expected["response"]["searchStatus"]["work"]["budgetSeconds"] = seconds
                    mismatches = list(islice(differences(expected, actual), 24))
                    self.assertFalse(mismatches, "\n".join(mismatches))

            # 改动隔离目录中 source-lock 的一个结尾空白字节，JSON 内容保持等价。
            source_lock = directory / "data/source-lock.json"
            original = source_lock.read_bytes()
            self.assertTrue(original.endswith(b"\n"))
            source_lock.write_bytes(original[:-1] + b" ")
            changed = self.probe(directory)
            new_digest = changed["engineFingerprint"]
            self.assertRegex(new_digest, r"\A[0-9a-f]{16}\Z")
            self.assertNotEqual(new_digest, FINGERPRINT)
            self.assertNotEqual(new_digest, LEGACY_FINGERPRINT)
            self.assertFalse(list(differences(dict(HEALTH, engineFingerprint=new_digest), changed)))


if __name__ == "__main__":
    unittest.main()
