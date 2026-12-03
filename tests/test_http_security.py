"""Loopback policy and HTTP wire tests with connected sockets for restricted runners."""
from collections import OrderedDict, deque
from contextlib import contextmanager
import errno
import http.client
import io
import json
import os
import socket
import threading
import time
from unittest.mock import Mock, patch

import pytest

import app
with patch.dict(os.environ):
    import launch
from tools import bake_analysis_statics as publisher
from wfarsenal import http_server, search_session

BRATON = "/Lotus/Weapons/Tenno/Rifle/BratonPrime"
ANALYSIS = {
    "weapon": BRATON, "fireMode": 0, "profile": "standard", "disposition": 1.2,
    "stats": [{"code": "0", "value": 169, "negative": False}, {"code": "1", "value": 135, "negative": False}],
    "rivenCard": {"rank": 8, "polarity": "AP_ATTACK"}, "headshotChance": 0,
    "_reuseIncarnonWitness": True, "_useBakedIncarnonBaselines": True,
}


@contextmanager
def transport(handler):
    # Only bind/listen are substituted. Admission, worker dispatch, readers,
    # writers, HTTP parsing and the selected handler all run normally.
    with patch.object(http_server.BoundedHTTPServer, "server_bind"), \
            patch.object(http_server.BoundedHTTPServer, "server_activate"):
        server = app.create_server(port=8765, handler=handler)
    with server:
        yield server


def exchange(server, wire, *, peer="127.0.0.1"):
    client, accepted = socket.socketpair()
    with client:
        client.settimeout(5)
        client.sendall(wire)
        client.shutdown(socket.SHUT_WR)
        server.process_request(accepted, (peer, 1))
        response = http.client.HTTPResponse(client)
        response.begin()
        return response.status, json.loads(response.read())


def request(server, path, body=None, *, headers=(), peer="127.0.0.1", host="127.0.0.1:8765"):
    data = b"" if body is None else json.dumps(body).encode()
    lines = [f"{'GET' if body is None else 'POST'} {path} HTTP/1.1", f"Host: {host}"]
    if body is not None:
        lines.append(f"Content-Length: {len(data)}")
    lines.extend(f"{key}: {value}" for key, value in headers)
    return exchange(server, ("\r\n".join(lines) + "\r\n\r\n").encode() + data, peer=peer)


@pytest.fixture(params=[app.PortableHandler, launch.PinnedHandler])
def server(request):
    with transport(request.param) as server:
        yield server


@pytest.fixture(autouse=True)
def isolated_state(monkeypatch):
    monkeypatch.setattr(app, "_ANALYZE_PROGRESS", {})
    monkeypatch.setattr(app, "_FINISHED_PROGRESS", OrderedDict())
    monkeypatch.setattr(app, "_PROGRESS_CREATIONS", deque())
    monkeypatch.setattr(app, "_ANALYSIS_RESULTS", OrderedDict())
    monkeypatch.setattr(app, "_PUBLIC_STATICS_CACHE", OrderedDict())


def test_admission_and_progress_lifecycle(server):
    body = {**ANALYSIS, "progressToken": "ticket"}
    with app._interactive_analysis_gate():
        status, error = request(server, "/api/analyze", body)
    assert (status, error["error"]["code"]) == (503, "engine_busy")
    assert not app._ANALYZE_PROGRESS and not app._FINISHED_PROGRESS
    for failure in (RuntimeError("failed"), search_session.SearchCancelled(), None):
        token = type(failure).__name__
        def finish(*args, **kwargs):
            assert app.ANALYZE_LOCK.locked()
            assert token in app._ANALYZE_PROGRESS
            app._report_analysis_progress(token, "baseline|2")
            if failure:
                raise failure
            return {}
        original = app._finish_analysis_progress
        def before_release(*args):
            assert app.ANALYZE_LOCK.locked()
            original(*args)
        with patch.object(app, "_run_analysis", finish), patch.object(app, "_finish_analysis_progress", before_release):
            status, _ = request(server, "/api/analyze", {**body, "progressToken": token})
        assert status == (500 if isinstance(failure, RuntimeError) else 409 if failure else 200)
        assert not app.ANALYZE_LOCK.locked() and not app._ANALYZE_PROGRESS
        status, progress = request(server, "/api/analyze/progress?id=" + token)
        assert status == 200 and progress["done"] and progress["evaluations"] == 2
        assert bool(progress["error"]) == bool(failure)


def test_progress_order_cap_duplicates_and_idle_get(server):
    with patch.object(app.time, "monotonic", return_value=0):
        for i in range(130):
            app._begin_analysis_progress(str(i))
            app._finish_analysis_progress(str(i))
        assert list(app._FINISHED_PROGRESS) == [str(i) for i in range(2, 130)]
        app._begin_analysis_progress("active")
        for token in ("active", "129"):
            with pytest.raises(app.SimulationError):
                app._begin_analysis_progress(token)
    with patch.object(app.time, "monotonic", return_value=600):
        status, result = request(server, "/api/analyze/progress?id=129")
        assert (status, result["error"]["code"]) == (404, "unknown_token")
        assert not app._FINISHED_PROGRESS and not app._read_progress("active")["done"]
        app._begin_analysis_progress("129")


def test_progress_rate_limit_after_admission(server):
    with patch.object(app, "_run_analysis", return_value={}):
        app._PROGRESS_CREATIONS.extend([time.monotonic()] * 32)
        status, result = request(server, "/api/analyze", {**ANALYSIS, "progressToken": "next"}, peer="192.0.2.1")
    assert (status, result["error"]["code"]) == (429, "progress_rate_limited")
    assert not app._read_progress("next")


def test_public_schema_precedes_result_cache_and_optimizer(server, tmp_path, monkeypatch):
    cached = {"published": {"counts": {"2": [1]}}}
    monkeypatch.setattr(app, "ANALYSIS_STATICS_CACHE", cached)
    disk = tmp_path / "statics.json"
    monkeypatch.setattr(app, "ANALYSIS_STATICS_CACHE_PATH", disk)
    def solve(_, req, **kwargs):
        assert req["_reuseIncarnonWitness"] and req["_useBakedIncarnonBaselines"]
        kwargs["statics_cache"]["published"]["counts"]["2"].append(2)
        kwargs["statics_cache"]["__dirty__"] = True
        return {"searchWork": {"limited": 0}}
    with patch.object(app.optimizer, "analyze_riven_request", side_effect=solve) as optimizer, \
            patch.object(app, "_persist_analysis_statics_cache", side_effect=AssertionError("persisted")):
        assert request(server, "/api/analyze", ANALYSIS)[0] == 200
        assert request(server, "/api/analyze", ANALYSIS)[1]["responseCache"] == "exact-request-hit"
        for bad in ([{field: True} for field in ("_bakeStaticsOnly", "_bakeIncarnonBaselines",
                         "_bakeNegativeClassificationOnly", "_staticsProfile", "_cacheAssembly", "_extra", "typo")] +
                    [{"_reuseIncarnonWitness": 1}, {"_useBakedIncarnonBaselines": "true"},
                     {"arcanes": [{"path": "x", "extra": 1}]}, {"stats": [{"code": "0", "extra": 1}]},
                     {"benchmarkTarget": {"enemyEnhancements": {"foo": True}}},
                     {"scenario": {"combatState": {"extra": True}}}, {"_searchBudgetSeconds": None},
                     {"_searchBudgetSeconds": True}, {"_searchBudgetSeconds": 0},
                     {"_searchBudgetSeconds": float("nan")}, {"_searchBudgetSeconds": float("inf")}]):
            status, result = request(server, "/api/analyze", {**ANALYSIS, **bad})
            assert (status, result["error"]["code"]) == (422, "invalid_request"), bad
        assert optimizer.call_count == 1
        legacy = {**ANALYSIS, "sourceWeapon": BRATON, "sourceDisposition": 1.2}
        del legacy["weapon"], legacy["disposition"]
        assert request(server, "/api/analyze", legacy)[0] == 200
    assert cached == {"published": {"counts": {"2": [1]}}}
    assert not list(tmp_path.iterdir())


def test_budget_stops_real_work_and_partial_is_uncached(server, monkeypatch):
    monkeypatch.setenv("WF_SEARCH_NO_DEADLINE", "1")
    with search_session.compute_scope({"profile": "fast", "_searchBudgetSeconds": 90}) as budget:
        assert budget.seconds == 60.0
        budget.quota = 2
        search_session.check_cancelled(1)
        with search_session.compute_scope({"profile": "deep"}) as same:
            assert same is budget
            search_session.check_cancelled(1)
            with pytest.raises(search_session.BudgetExhausted):
                search_session.check_cancelled(1)
        assert budget.evaluations == 2
    with search_session.compute_scope({}, offline_benchmark=True) as offline:
        assert offline.seconds is None
    seen = []
    @search_session.session_request
    def solve(_exports, req, **kwargs):
        budget = search_session.CURRENT_BUDGET.get()
        budget.quota = 1
        state = search_session.SESSION.get()
        state["partial"] = lambda: {"searchStatus": {}, "skipped": [], "actual": {"score": 1}}
        search_session.check_cancelled(1)
        seen.append(budget.evaluations)
        search_session.check_cancelled(1)
        pytest.fail("work continued beyond quota")
    with patch.object(app.optimizer, "analyze_riven_request", solve):
        for _ in range(2):
            status, result = request(server, "/api/analyze", ANALYSIS)
            assert status == 200 and result["searchWork"]["limited"] == 1
            assert result["searchStatus"]["status"] == "heuristic-budget-limited"
    assert seen == [1, 1] and not app._ANALYSIS_RESULTS
    with patch.object(app, "_run_analysis", side_effect=search_session.BudgetExhausted()):
        status, result = request(server, "/api/analyze", ANALYSIS)
        assert (status, result["error"]["code"]) == (503, "compute_budget_exhausted")


def test_matrix_budget_and_busy_health(server):
    body = {"weapon": BRATON, "_searchBudgetSeconds": .1}
    entered = threading.Event()
    release = threading.Event()
    def build(req, **kwargs):
        assert "_searchBudgetSeconds" not in req
        assert search_session.CURRENT_BUDGET.get().seconds == .1
        entered.set()
        release.wait(4)
        raise search_session.BudgetExhausted()
    results = []
    before = len(app._TRAIT_MATRIX_RESULTS)
    with patch.object(app, "build_weapon_payload", build), patch.object(launch, "health", return_value={"ok": True}):
        worker = threading.Thread(target=lambda: results.append(request(server, "/api/trait-matrix", body)))
        worker.start()
        try:
            assert entered.wait(3)
            status, error = request(server, "/api/build", {})
            assert (status, error["error"]["code"]) == (503, "engine_busy")
            assert request(server, "/api/health")[0] == request(server, "/api/catalog")[0] == 200
        finally:
            release.set()
            worker.join(5)
    assert results[0][1]["error"]["code"] == "compute_budget_exhausted"
    assert len(app._TRAIT_MATRIX_RESULTS) == before


def test_settings_authorization_and_atomic_update(server, tmp_path, monkeypatch):
    settings = tmp_path / "settings.json"
    monkeypatch.setattr(app, "ENGINE_SETTINGS_PATH", settings)
    scheduler = app.parallel._Scheduler()
    scheduler.workers, scheduler.low_priority = 1, True
    monkeypatch.setattr(app.parallel, "SCHEDULER", scheduler)
    body = {"compute": {"workers": 1, "lowPriority": False}}
    origin = ("Origin", "http://127.0.0.1:8765")
    media = ("Content-Type", "application/json; charset=utf-8")
    assert request(server, "/api/settings", body)[0] == 403
    console = io.StringIO()
    with patch.object(console, "isatty", return_value=True), patch.object(http_server.sys, "stderr", console):
        http_server.enable_local_admin(server)
    secret, csrf = server.admin
    assert len(secret) >= 43 and len(csrf) >= 43 and secret != csrf
    auth = ("Authorization", "Bearer " + secret)
    header = ("X-CSRF-Token", csrf)
    headers = (auth, origin, header, media)
    for override, expected in [
        ({"headers": (media,)}, 403), ({"headers": (auth, origin, media)}, 403),
        ({"headers": (auth, origin, ("X-CSRF-Token", "wrong"), media)}, 403),
        ({"headers": (auth, origin, header)}, 415),
        ({"headers": (auth, origin, header, ("Content-Type", "text/plain"))}, 415),
        ({"headers": (auth, header, ("Origin", "null"), media)}, 403),
        ({"headers": (auth, header, ("Origin", "http://localhost:8765"), media)}, 403),
        ({"headers": headers, "host": "example.invalid:8765"}, 403),
        ({"headers": headers, "host": "127.0.0.1:8766"}, 403),
        ({"headers": headers, "peer": "192.0.2.1"}, 403),
        ({"headers": (*headers, origin)}, 403),
    ]:
        assert request(server, "/api/settings", body, **override)[0] == expected
        assert not settings.exists() and scheduler.low_priority
    status, public = request(server, "/api/settings")
    assert status == 200 and secret not in json.dumps(public) and csrf not in json.dumps(public)
    assert request(server, "/api/settings", {"compute": {"workers": 0}}, headers=headers)[0] == 422
    assert not settings.exists() and scheduler.low_priority
    assert request(server, "/api/settings", body, headers=headers)[0] == 200
    assert json.loads(settings.read_bytes()) == body and not scheduler.low_priority
    with patch.object(app.os, "replace", side_effect=OSError):
        status, error = request(server, "/api/settings", {"compute": {"lowPriority": True}}, headers=(auth, media))
        assert (status, error["error"]["code"]) == (500, "settings_write_failed")
    assert list(tmp_path.iterdir()) == [settings] and json.loads(settings.read_bytes()) == body
    assert not scheduler.low_priority
    scheduler.low_priority = True
    monkeypatch.setenv("WF_ENGINE_WORKERS", "1")
    app._load_engine_settings()
    assert scheduler.low_priority
    monkeypatch.delenv("WF_ENGINE_WORKERS")
    app._load_engine_settings()
    assert not scheduler.low_priority


def test_framing_and_phase_limits(server, monkeypatch):
    monkeypatch.setattr(http_server, "MAX_LINE", 128)
    monkeypatch.setattr(http_server, "MAX_HEADER_BYTES", 160)
    monkeypatch.setattr(http_server, "MAX_HEADERS", 3)
    for wire, status in [
        (b"GET /" + b"x"*128 + b" HTTP/1.1\r\n\r\n", 414),
        (b"GET / HTTP/1.1\r\nX: " + b"x"*128 + b"\r\n\r\n", 431),
        (b"GET / HTTP/1.1\r\n" + (b"X: x\r\n"*4) + b"\r\n", 431),
        (b"GET / HTTP/1.1\r\n" + ((b"X: "+b"x"*78+b"\r\n")*2) + b"\r\n", 431),
        (b"POST /api/build HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n", 400),
        (b"POST /api/build HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n", 400),
        (b"POST /api/settings HTTP/1.1\r\nContent-Length: 4097\r\n\r\n", 413),
        (b"POST /api/build HTTP/1.1\r\nContent-Length: 131073\r\n\r\n", 413),
        (b"POST /api/build HTTP/1.1\r\nContent-Length: 3\r\n\r\n{}", 400),
    ]:
        assert exchange(server, wire)[0] == status
    with patch.object(app, "build_weapon_route", return_value={}):
        assert request(server, "/api/build", {})[0] == 200


def test_deadlines_include_progress_and_writes(monkeypatch):
    sock = Mock()
    sock.recv_into.return_value = sock.send.return_value = 1
    clock = [100.]
    monkeypatch.setattr(http_server.time, "monotonic", lambda: clock[0])
    reader = http_server._SocketInput(sock, 103.)
    for now in (100., 101., 102.):
        clock[0] = now
        assert reader.readinto(bytearray(1)) == 1
        sock.settimeout.assert_called_with(103. - now)
    clock[0] = 103.
    with pytest.raises(TimeoutError):
        reader.readinto(bytearray(1))
    writer = http_server._SocketOutput(sock)
    writer.write(b"x")
    clock[0] += http_server.WRITE_SECONDS
    with pytest.raises(TimeoutError):
        writer.write(b"x")


def test_connection_admission_and_release(monkeypatch):
    monkeypatch.setattr(http_server, "MAX_CONNECTIONS", 1)
    monkeypatch.setattr(http_server, "HTTP_WORKERS", 1)
    monkeypatch.setattr(http_server, "HEADER_SECONDS", .08)
    with transport(app.PortableHandler) as server:
        client, accepted = socket.socketpair()
        with client:
            server.process_request(accepted, ("127.0.0.1", 0))
            extra, second = socket.socketpair()
            with extra:
                extra.settimeout(2)
                server.process_request(second, ("127.0.0.1", 0))
                assert extra.recv(1) == b""
            client.settimeout(2)
            assert client.recv(1) == b""
        assert server.connections.acquire(timeout=2)
        server.connections.release()
        assert request(server, "/api/health")[0] == 200


def test_real_listener_when_available():
    with pytest.raises(ValueError):
        app.create_server("0.0.0.0", 0)
    try:
        listener = app.create_server(port=0)
    except OSError as error:
        if error.errno in (errno.EPERM, errno.EACCES):
            pytest.skip("loopback bind denied by runtime")
        raise
    with listener:
        worker = threading.Thread(target=listener.handle_request)
        worker.start()
        with socket.create_connection(listener.server_address, timeout=3) as client:
            client.sendall(b"GET /api/health HTTP/1.0\r\n\r\n")
            response = http.client.HTTPResponse(client)
            response.begin()
            assert response.status == 200
        worker.join(3)


def test_offline_atomic_publication_and_limits(tmp_path, monkeypatch):
    output = tmp_path / "statics.json"
    row = {"tier2": "2-1", "tier3": "3-1", "tier4": "4-1"}
    job = {"request": ANALYSIS, "routes": [row, {"2": "1", "3": "1", "4": "1"}]}
    def calculate(req, entries, *, offline):
        assert offline and req["_bakeStaticsOnly"] and req["_bakeIncarnonBaselines"] == [row]
        entries["entry"] = {"nested": ["测试"]}
        entries["__dirty__"] = True
        return {"searchWork": {"limited": 0}}
    with patch.object(app, "_run_analysis", side_effect=calculate) as solve:
        publisher.bake(job, output)
        old = output.read_bytes()
        assert app._read_analysis_statics_cache(output, app.ENGINE_FINGERPRINT) == {"entry": {"nested": ["测试"]}}
        for routes in ([row]*65, [row, {**row, "tier4": "absent"}]):
            with pytest.raises(ValueError):
                publisher.bake({**job, "routes": routes}, output)
        with publisher.single_writer(output), pytest.raises(OSError):
            publisher.bake(job, output)
        assert solve.call_count == 1 and output.read_bytes() == old
    for failure in ("solver", "size", "count"):
        def fail(req, entries, **kwargs):
            entries.update(extra={"name": "路"*1000}, __dirty__=True)
            if failure == "solver":
                raise RuntimeError("interrupted bake")
            return {"searchWork": {"limited": 0}}
        with monkeypatch.context() as m:
            m.setattr(app, "_run_analysis", fail)
            m.setattr(app, "MAX_STATICS_BYTES", len(old)+10 if failure == "size" else 16*1024*1024)
            m.setattr(app, "MAX_STATICS_ENTRIES", 1 if failure == "count" else 4096)
            with pytest.raises((ValueError, RuntimeError)):
                publisher.bake(job, output)
        assert output.read_bytes() == old


def consume_one_score(_):
    search_session.check_cancelled(1)
    return True


def test_process_workers_share_real_quota(monkeypatch):
    monkeypatch.setattr(app.parallel.SCHEDULER, "workers", 2)
    monkeypatch.delenv("WF_ANALYZER_SERIAL", raising=False)
    with search_session.compute_scope({"profile": "fast"}) as budget:
        budget.quota = 2
        search_session.check_cancelled(1)
        pool = app.parallel.get_pool()
        futures = [pool.submit(consume_one_score, None) for _ in range(2)]
        successes = 0
        for future in futures:
            try:
                successes += future.result(timeout=15)
            except search_session.BudgetExhausted:
                pass
        assert successes == 1 and budget.evaluations == 2


def test_body_stage_expires_on_its_own(server, monkeypatch):
    monkeypatch.setattr(http_server, "BODY_SECONDS", .06)
    client, accepted = socket.socketpair()
    with client:
        client.settimeout(2)
        client.sendall(b"POST /api/build HTTP/1.0\r\nContent-Length: 2\r\n\r\n{")
        server.process_request(accepted, ("127.0.0.1", 0))
        assert client.recv(1) == b""
    assert request(server, "/api/settings")[0] == 200


def test_read_limits_reject_library_before_solver(tmp_path, monkeypatch):
    path = tmp_path / "statics.json"
    with patch.object(app, "_run_analysis", side_effect=AssertionError("premature optimization")):
        for key, limit, document in [
            ("MAX_STATICS_ENTRIES", 1, b'{"entries":{"a":{},"b":{}}}'),
            ("MAX_STATICS_BYTES", 5, b'{"entries":{}}'),
        ]:
            path.write_bytes(document)
            with monkeypatch.context() as m:
                m.setattr(app, key, limit)
                with pytest.raises(ValueError):
                    publisher.bake({"request": ANALYSIS}, path)
            assert path.read_bytes() == document


def test_partial_real_analysis_keeps_card_and_placement():
    body = {**ANALYSIS, "maxFill": 1, "benchmarkTarget": {"windowSeconds": .2}}
    # Stop at a deterministic boundary after the actual card has a valid build.
    report = app._report_analysis_progress
    def stop(token, stage):
        if stage == "recommendation":
            raise search_session.BudgetExhausted("phase checkpoint")
        report(token, stage)
    with patch.object(app, "_report_analysis_progress", stop):
        result = app.analyze_payload({**body, "progressToken": "checkpoint"})
    assert result["searchWork"]["limited"] >= 1 and not app._ANALYSIS_RESULTS
    actual = result["actual"]
    assert actual["riven"]["rank"] == 8 and actual["riven"]["drain"] == 18
    assert actual["forma"]["fits"] and len(actual["forma"]["placement"]) == 8
    assert result["scoringValues"]["actual"] == actual["scoringScore"]
    assert result["contextHash"] and result["evaluationTarget"]["windowSeconds"] == .2


def test_progress_reads_only_oldest_unexpired_entry(monkeypatch):
    class History(OrderedDict):
        inspected = 0
        def values(self):
            for entry in super().values():
                self.inspected += 1
                yield entry
        def items(self):
            raise AssertionError("full scan of finished history")

    history = History()
    monkeypatch.setattr(app, "_FINISHED_PROGRESS", history)
    with patch.object(app.time, "monotonic", return_value=1):
        for key in ("a", "b", "c", "d"):
            app._begin_analysis_progress(key)
            app._finish_analysis_progress(key)
        history.inspected = 0
        assert app._read_progress("c")["done"]
        assert history.inspected == 1


def test_arena_holds_slot_until_worker_finishes(server):
    from wfarsenal import arena
    entered, release = threading.Event(), threading.Event()
    def prepare(_):
        entered.set()
        release.wait(3)
        assert search_session.CURRENT_BUDGET.get().seconds == 60.0
        raise ValueError("finished fixture")
    jobs = arena.ArenaJobs()
    with patch.object(arena, "JOBS", jobs), patch.object(app, "_arena_context", prepare):
        status, response = request(server, "/api/arena/jobs", {"profile": "fast"})
        assert status == 200 and entered.wait(2)
        try:
            for path in ("/api/build", "/api/arena/jobs"):
                status, error = request(server, path, {})
                assert (status, error["error"]["code"]) == (503, "engine_busy")
            assert request(server, "/api/arena/cancel", {"id": response["id"]})[0] == 200
        finally:
            release.set()
        assert app._HTTP_COMPUTE_SLOT.acquire(timeout=2)
        app._HTTP_COMPUTE_SLOT.release()
        assert jobs.get(response["id"])["message"] == "finished fixture"


def test_legacy_golden_fields_and_build_hints():
    from tools.phase0_benchmark_and_record import golden_cases
    cases = [c for c in golden_cases() if c["path"] == "/api/analyze"]
    assert len(cases) == 2
    for case in cases:
        app._validate_analysis({**case["body"], "autoIncarnon": False, "autoExilus": False})
    for bad in ({"rank": True}, {"slotCount": 9}, {"autoExilus": 1}):
        with pytest.raises(ValueError):
            app._validate_analysis({**cases[0]["body"], **bad})


def test_matrix_short_hint_includes_preprocessing():
    now = [0.]
    normalize = app._loadout_target_fields
    def preprocess(payload):
        now[0] += .01
        return normalize(payload)
    with patch.object(app.time, "monotonic", side_effect=lambda: now[0]), \
            patch.object(app, "_loadout_target_fields", preprocess), \
            patch.object(app, "build_weapon_payload", side_effect=AssertionError("started after deadline")):
        with pytest.raises(search_session.BudgetExhausted):
            app.trait_matrix_payload({"weapon": BRATON, "_searchBudgetSeconds": .001})
