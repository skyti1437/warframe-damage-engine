"""Checked differences between the Python reference and the 45.0.2 standalone release."""

import copy
import json
from pathlib import Path

from tools.phase0_benchmark_and_record import differences


BUILD = "45.0.2"
FINGERPRINT = "e2aef55bf17e5ade"
# The Python reference hashes its own scoring sources and native extension.
PYTHON_FINGERPRINT = "8f9a0505151023ce"
DELTAS = json.loads((Path(__file__).parent / "golden" / "standalone_delta.json").read_text(encoding="utf-8"))


def standalone_response(case_id, reference):
    """Verify the reference side of each change before comparing the entire Rust response."""
    result = copy.deepcopy(reference)
    for path, before, after in DELTAS.get(case_id, ()):
        parent = result
        for key in path[:-1]:
            parent = parent[key]
        key = path[-1]
        if "insert" in before:
            parent.insert(key, after["value"])
            continue
        if "value" in before:
            expected = before["value"]
            actual = parent[key]
            if case_id == "catalog" and actual != expected:
                raise AssertionError((case_id, path, expected, actual))
            mismatch = next(differences(expected, actual), None)
            if mismatch:
                raise AssertionError((case_id, path, mismatch))
        elif key in parent:
            raise AssertionError((case_id, path, "unexpected reference field"))
        if "value" in after:
            parent[key] = after["value"]
        else:
            del parent[key]
    return result
