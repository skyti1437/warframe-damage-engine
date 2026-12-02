"""通过真实发布进程验证 Phase 0 黄金夹具。"""

import errno
import http.client
import os
import socket
from threading import Thread
import unittest
from unittest.mock import patch

from tools.phase0_benchmark_and_record import verify_golden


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

    with launch.app._disable_analysis_statics_persistence(), patch.object(http.client, "HTTPConnection", Connection):
        return verify_golden("http://localhost")


class Phase0GoldenTests(unittest.TestCase):
    def test_phase0_golden_over_http(self):
        try:
            failures = verify_golden()
        except RuntimeError as error:
            cause = error.__cause__
            if not isinstance(cause, OSError) or cause.errno not in (errno.EACCES, errno.EPERM, errno.EAFNOSUPPORT):
                raise
            failures = verify_over_socketpair()
        self.assertFalse(failures, "\n".join(failures))


if __name__ == "__main__":
    unittest.main()
