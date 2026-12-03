"""Transport limits for the two loopback HTTP entry points."""
from concurrent.futures import ThreadPoolExecutor
import io
import ipaddress
import re
import secrets
import socket
import sys
import threading
import time
from http.server import HTTPServer
from urllib.parse import urlsplit

MAX_CONNECTIONS = 32
HTTP_WORKERS = MAX_CONNECTIONS  # Every admitted connection has a worker; overload never queues a probe.
MAX_LINE = 8192
MAX_HEADERS = 64
MAX_HEADER_BYTES = 32768
IDLE_SECONDS = 5
HEADER_SECONDS = 10
BODY_SECONDS = 15
WRITE_SECONDS = 15


class _SocketInput(io.RawIOBase):
    def __init__(self, sock, deadline):
        self.sock = sock
        self.deadline = deadline

    def readable(self):
        return True

    def readinto(self, buffer):
        self.sock.settimeout(_timeout(self.deadline))
        return self.sock.recv_into(buffer)


def _timeout(deadline):
    remaining = deadline - time.monotonic()
    if remaining <= 0:
        raise TimeoutError("HTTP I/O deadline reached")
    return min(IDLE_SECONDS, remaining)


class _SocketOutput(io.BufferedIOBase):
    def __init__(self, sock):
        self.sock = sock
        self.deadline = None

    def writable(self):
        return True

    def write(self, data):
        if self.deadline is None:
            self.deadline = time.monotonic() + WRITE_SECONDS
        view = memoryview(data)
        while view:
            self.sock.settimeout(_timeout(self.deadline))
            sent = self.sock.send(view)
            if not sent:
                raise ConnectionError("socket closed")
            view = view[sent:]
        return len(data)


class BoundedHandlerMixin:
    def setup(self):
        self.connection = self.request
        worker = getattr(self.server, "worker", None)
        accepted = getattr(worker, "started", time.monotonic())
        self._input = _SocketInput(self.connection, accepted + HEADER_SECONDS)
        self.rfile = io.BufferedReader(self._input)
        self.wfile = _SocketOutput(self.connection)

    def handle(self):
        # One request per accepted connection, including HTTP/1.1 clients.
        try:
            self.close_connection = True
            self.request_version = "HTTP/1.0"
            self.command = None
            self.requestline = ""
            self.raw_requestline = self.rfile.readline(MAX_LINE + 1)
            if not self.raw_requestline:
                return
            if len(self.raw_requestline) > MAX_LINE:
                self._send_error(414, "request_line_too_long", "request line exceeds limit")
                return
            headers = bytearray()
            for count in range(MAX_HEADERS + 1):
                _timeout(self._input.deadline)
                line = self.rfile.readline(MAX_LINE + 1)
                headers.extend(line)
                if len(headers) > MAX_HEADER_BYTES or len(line) > MAX_LINE:
                    self._send_error(431, "headers_too_large", "headers exceed limit")
                    return
                if line in (b"\r\n", b"\n"):
                    break
                if count == MAX_HEADERS:
                    self._send_error(431, "headers_too_large", "too many headers")
                    return
                if not re.fullmatch(rb"[!#$%&'*+.^_`|~0-9A-Za-z-]+:[^\x00-\x08\x0a-\x1f\x7f]*\r?\n", line):
                    self._send_error(400, "invalid_header", "invalid header")
                    return
            stream = self.rfile
            self.rfile = io.BytesIO(headers)
            try:
                if not self.parse_request():
                    return
            finally:
                self.rfile = stream
            lengths = self.headers.get_all("Content-Length", [])
            if self.headers.get_all("Transfer-Encoding") or len(lengths) > 1 or (
                    lengths and not re.fullmatch(r"[0-9]{1,18}", lengths[0])):
                self._send_error(400, "invalid_length", "invalid body framing")
                return
            limit = 4096 if urlsplit(self.path).path == "/api/settings" else self.max_request_bytes
            if lengths and int(lengths[0]) > limit:
                self._send_error(413, "request_too_large", "body exceeds limit")
                return
            self._input.deadline = time.monotonic() + BODY_SECONDS
            method = getattr(self, "do_" + self.command, None)
            if method is None:
                self._send_error(501, "unsupported_method", "unsupported method")
                return
            method()
        except (TimeoutError, ConnectionError):
            self.close_connection = True


class BoundedHTTPServer(HTTPServer):
    def __init__(self, address, handler):
        self.connections = threading.BoundedSemaphore(MAX_CONNECTIONS)
        self.worker = threading.local()
        self.pool = ThreadPoolExecutor(max_workers=HTTP_WORKERS, thread_name_prefix="http")
        self.admin = None
        super().__init__(address, handler)

    def process_request(self, request, client_address):
        if not self.connections.acquire(blocking=False):
            self.shutdown_request(request)
            return
        try:
            self.pool.submit(self._serve, request, client_address, time.monotonic())
        except BaseException:
            self.connections.release()
            raise

    def _serve(self, request, client_address, started):
        self.worker.started = started
        try:
            self.finish_request(request, client_address)
        except OSError:
            pass
        except Exception:
            self.handle_error(request, client_address)
        finally:
            try:
                self.shutdown_request(request)
            finally:
                self.connections.release()

    def server_close(self):
        super().server_close()
        self.pool.shutdown(wait=True)


def loopback_server(host, port, handler):
    if host == "localhost":
        host = "127.0.0.1"
    address = ipaddress.ip_address(host)
    if not address.is_loopback:
        raise ValueError("server requires a loopback bind address")
    if address.version == 6:
        class IPv6Server(BoundedHTTPServer):
            address_family = socket.AF_INET6
        return IPv6Server((host, port), handler)
    return BoundedHTTPServer((host, port), handler)


def enable_local_admin(server):
    if not sys.stderr.isatty():
        raise ValueError("local admin requires a private interactive terminal")
    credential = secrets.token_urlsafe(32)
    csrf = secrets.token_urlsafe(32)
    print(f"Authorization: Bearer {credential}\nX-CSRF-Token: {csrf}", file=sys.stderr)
    server.admin = (credential, csrf)


def settings_authorized(handler):
    server = handler.server
    if not getattr(server, "admin", None) or not ipaddress.ip_address(handler.client_address[0]).is_loopback:
        return False
    address, port = server.server_address[:2]
    host = ("[" + address + "]") if ":" in address else address
    allowed = {f"{host}:{port}", f"localhost:{port}"}
    if port == 80:
        allowed.update((host, "localhost"))
    hosts = handler.headers.get_all("Host", [])
    if len(hosts) != 1 or hosts[0] not in allowed:
        return False
    credential, csrf = server.admin
    auth = handler.headers.get_all("Authorization", [])
    if len(auth) != 1 or not secrets.compare_digest(auth[0].encode(), ("Bearer " + credential).encode()):
        return False
    origins = handler.headers.get_all("Origin", [])
    if not origins and not any(key.lower().startswith("sec-fetch-") for key in handler.headers):
        return True
    tokens = handler.headers.get_all("X-CSRF-Token", [])
    return (origins == ["http://" + hosts[0]] and len(tokens) == 1
            and secrets.compare_digest(tokens[0].encode(), csrf.encode()))
