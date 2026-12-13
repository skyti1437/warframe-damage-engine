"""通过真实发布进程验证 Phase 0 黄金夹具。"""

import hashlib
import http.client
import json
import os
import socket
from threading import Thread
import unittest
from unittest.mock import patch

from tools.phase0_benchmark_and_record import GOLDEN, request_json, stable_response, verify_golden
from tests.release_baseline import BUILD, PYTHON_FINGERPRINT


def verify_over_socketpair():
    with patch.dict(os.environ):
        import launch

    class Handler(launch.PinnedHandler):
        def log_message(self, format, *args):
            pass

    class Connection(http.client.HTTPConnection):
        def connect(self):
            server, self.sock = socket.socketpair()
            self.sock.settimeout(self.timeout)

            def handle():
                with server:
                    Handler(server, ("localhost", 0), None)

            Thread(target=handle, daemon=True).start()

    # Exercise the legacy HTTP adapter against the current Python cache identity.
    with (
        launch.app._disable_analysis_statics_persistence(),
        patch.object(http.client, "HTTPConnection", Connection),
        patch.object(launch, "BUILD", BUILD),
        patch.object(launch, "FINGERPRINT", PYTHON_FINGERPRINT),
    ):
        for case in json.loads(GOLDEN.read_bytes())["cases"]:
            status, body = request_json("http://localhost", case)
            payload = json.dumps(stable_response(case["path"], body), sort_keys=True, allow_nan=False)
            yield case["id"], status, hashlib.sha256(payload.encode()).hexdigest()


class Phase0GoldenTests(unittest.TestCase):
    def test_python_reference_over_socketpair(self):
        hashes = json.loads(GOLDEN.with_name("python_http_sha256.json").read_bytes())
        results = list(verify_over_socketpair())
        self.assertEqual(len(results), len(hashes))
        self.assertEqual({name for name, _, _ in results}, set(hashes))
        for name, status, digest in results:
            with self.subTest(case=name):
                self.assertEqual(status, 200)
                self.assertEqual(digest, hashes[name])

    def test_phase0_golden_over_http(self):
        failures = verify_golden()
        self.assertFalse(failures, "\n".join(failures))


if __name__ == "__main__":
    unittest.main()
