"""Publish statics for one local JSON job with a request and optional routes."""
import argparse
from contextlib import contextmanager
import json
import os
from pathlib import Path
import sys

if __package__ in ("", None):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import app
from wfarsenal.search_session import compute_scope


@contextmanager
def single_writer(path):
    # A stable sidecar inode protects read/merge/replace across processes.
    # The OS releases the advisory lock even if the writer is killed.
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.with_name(path.name + ".lock").open("a+b") as handle:
        if os.name == "nt":
            import msvcrt
            handle.seek(0)
            msvcrt.locking(handle.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def bake(job, output):
    app._check_fields(job, {"request", "routes"}, "bake job")
    request = job.get("request")
    app._validate_analysis(request)
    profile = app._solve_profile(request.get("profile"))
    if profile == "ultra":
        raise ValueError("ultra is a read-only profile")
    request = {**request, "_bakeStaticsOnly": True}
    if "routes" in job:
        if profile != "standard" or request.get("incarnonChoices") is not None:
            raise ValueError("route baking requires an automatic standard analysis")
        path = request.get("sourceWeapon") if request.get("disposition") is None else request.get("weapon")
        record = app.optimizer.resolve_record(app.EXPORTS["weapons"], path, kind="weapon")
        request["_bakeIncarnonBaselines"] = app.optimizer.normalize_bake_routes(job["routes"], record)
    identity = app.ANALYSIS_STATICS_RUNTIME_INPUTS
    if not identity:
        raise ValueError("runtime identity is unavailable")
    document = {"buildLabel": app.EXPORTS["buildLabel"], "stances": app._stances_fingerprint(),
                "inputs": identity, "cacheVersion": app.ANALYSIS_STATICS_CACHE_VERSION}
    with single_writer(output):
        try:
            previous = app._read_statics_document(output)
        except FileNotFoundError:
            previous = {}
        entries = previous["entries"] if all(previous.get(k) == v for k, v in document.items()) else {}
        with compute_scope(request, offline_bake=True):
            result = app._run_analysis(request, entries, offline=True)
        if not entries.pop("__dirty__", False) or result["searchWork"]["limited"]:
            raise ValueError("job did not produce complete publishable statics")
        if len(entries) > app.MAX_STATICS_ENTRIES:
            raise ValueError("statics exceed entry limit")
        encoded = json.dumps({**document, "entries": entries}, ensure_ascii=False,
                             allow_nan=False, separators=(",", ":")).encode("utf-8")
        if len(encoded) > app.MAX_STATICS_BYTES:
            raise ValueError("statics exceed byte limit")
        if app._analysis_inputs_fingerprint() != identity:
            raise ValueError("runtime identity changed during bake")
        app._atomic_write(output, encoded)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("job", type=Path)
    parser.add_argument("--output", type=Path, default=app.ANALYSIS_STATICS_CACHE_PATH)
    args = parser.parse_args()
    with args.job.open("rb") as handle:
        raw = handle.read(app.MAX_REQUEST_BYTES + 1)
    if len(raw) > app.MAX_REQUEST_BYTES:
        parser.error("job exceeds request size limit")
    bake(json.loads(raw.decode("utf-8")), args.output)


if __name__ == "__main__":
    main()
