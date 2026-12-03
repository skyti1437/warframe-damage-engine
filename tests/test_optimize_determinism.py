"""Compare isolated release servers, including the serial quota boundary and warm caches."""

import copy
import errno
import http.client
import json
import os
from pathlib import Path
import secrets
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from tests.test_phase2a_server import GOLDEN, HOST, ROOT, SERVER, free_port, ready_server
from tests.test_phase3a_build import BUILD, live_cases
from tests.test_phase3b_analyze_matrix import ANALYZE, MATRIX, case, live_analyze_cases, live_matrix_cases
from tools.phase0_benchmark_and_record import stable_response

THREADS = (1, 2, 4)


def environment(threads, quota=None):
    env = dict(os.environ, WF_OPTIMIZE_THREADS=str(threads), WF_OPTIMIZE_STATS="1", WF_SERVER_THREADS="1")
    env.pop("WF_COMPUTE_MAX_EVALUATIONS", None)
    if quota is not None:
        env["WF_COMPUTE_MAX_EVALUATIONS"] = str(quota)
    return env


def bits(value):
    if type(value) is float:
        return struct.pack(">d", value)
    if isinstance(value, dict):
        return {k: bits(v) for k, v in value.items()}
    if isinstance(value, list):
        return [bits(v) for v in value]
    return value


def port_if_permitted():
    try:
        return free_port()
    except OSError as error:
        if error.errno not in (errno.EACCES, errno.EPERM, errno.EAFNOSUPPORT):
            raise
        return None


def post(port, path, body, *, method="POST", headers=None):
    connection = http.client.HTTPConnection(HOST, port, timeout=120)
    try:
        connection.request(method, path, body=json.dumps(body).encode() if body is not None else None,
                           headers=headers or {})
        response = connection.getresponse()
        return response.status, json.load(response)
    finally:
        connection.close()


def batch(requests, threads, quota=None, *, binary=SERVER):
    # wait4 reports this child's high-water mark, independently of earlier runs.
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        source = root / "requests.json"
        source.write_text(json.dumps(requests), encoding="utf-8")
        with (root / "wire").open("w+b") as wire, (root / "log").open("w+b") as log:
            with subprocess.Popen([str(binary), "--request-batch", str(source)], cwd=ROOT,
                                  env=environment(threads, quota), stdout=wire, stderr=log) as process:
                metrics = {}
                if hasattr(os, "wait4"):
                    until = time.monotonic() + 150
                    while True:
                        pid, status, usage = os.wait4(process.pid, os.WNOHANG)
                        if pid:
                            process.returncode = os.waitstatus_to_exitcode(status)
                            break
                        if time.monotonic() > until:
                            process.kill()
                            raise TimeoutError("optimizer batch exceeded 150 seconds")
                        time.sleep(.02)
                    metrics["cpu_s"] = round(usage.ru_utime + usage.ru_stime, 3)
                    metrics["rss_mib"] = round(usage.ru_maxrss / (2**20 if sys.platform == "darwin" else 1024), 1)
                else:
                    process.wait(timeout=150)
                log.seek(0)
                lines = log.read().decode().splitlines()
                if process.returncode:
                    raise AssertionError("\n".join(lines))
                stats = [json.loads(line.removeprefix("wf-optimize ")) for line in lines if line.startswith("wf-optimize ")]
                wire.seek(0)
                return json.load(wire), stats, metrics


def isolated(requests, threads, quota=None):
    port = port_if_permitted()
    if port is None:
        return batch(requests, threads, quota)[0]
    result = []
    with patch.dict(os.environ, environment(threads, quota), clear=True), ready_server([str(SERVER)], port):
        for request in requests:
            status, response = post(port, request["path"], request["body"])
            result.append(dict(id=request["id"], status=status, response=response))
    return result


def quota_case():
    body = {**live_analyze_cases()[2]["body"], "slotCount": 3, "maxFill": 2,
            "benchmarkTarget": {"level": 170, "windowSeconds": .1}}
    return case("quota", ANALYZE, body)


class OptimizeDeterminismTests(unittest.TestCase):
    def compare(self, requests, left, right):
        self.assertEqual(len(left), len(requests))
        self.assertEqual(len(right), len(requests))
        for req, a, b in zip(requests, left, right):
            with self.subTest(case=req["id"]):
                self.assertEqual((a["id"], a["status"]), (b["id"], b["status"]))
                self.assertEqual(a["response"].get("responseCache"), b["response"].get("responseCache"))
                self.assertEqual(bits(stable_response(req["path"], copy.deepcopy(a["response"]))),
                                 bits(stable_response(req["path"], copy.deepcopy(b["response"]))))

    def test_complete_and_warm(self):
        build = {r["id"]: r["body"] for r in live_cases()}
        analysis = {r["id"]: r["body"] for r in live_analyze_cases()}
        tie = next(r for r in json.loads(GOLDEN.read_text())["cases"] if r["id"] == "build-burston-auto-tie")
        route = case("route", ANALYZE, {**analysis["incarnon-route-screen"], "slotCount": 3, "maxFill": 3})
        weak = case("auto-exilus", ANALYZE, {**analysis["legal-fusion"], "slotCount": 3, "exilus": {"mode": "auto"}})
        matrix = live_matrix_cases()[:3]
        requests = [case("tie", BUILD, tie["body"]), case("elements", BUILD, build["required-and-excluded"]),
                    case("riven", BUILD, build["rifle-riven-and-arcane"]), weak, route, route, *matrix]
        reference = isolated(requests, 1)
        for row in reference:
            self.assertEqual(row["status"], 200, row["response"].get("error"))
            self.assertEqual(row["response"].get("searchWork", {}).get("limited", 0), 0)
        self.assertTrue(reference[3]["response"]["actual"]["exilus"]["path"])
        self.assertEqual(len(reference[3]["response"]["targetCalibration"]["hardnessNodes"]), 3)
        self.assertTrue(reference[4]["response"]["searchWork"]["memoHits"])
        self.assertEqual(reference[4]["response"]["responseCache"], "miss")
        self.assertEqual(reference[5]["response"]["responseCache"], "exact-request-hit")
        if binary := os.environ.get("WF_OPTIMIZE_REFERENCE_SERVER"):
            self.compare(requests, batch(requests, 1, binary=binary)[0], reference)
        for threads in THREADS[1:]:
            self.compare(requests, reference, isolated(requests, threads))

    def test_quota_prefix(self):
        req = quota_case()
        requests = [req, req]
        live = port_if_permitted() is not None
        full, stats, _ = batch(requests, 1)
        cost = stats[0]["charged"]
        self.assertGreater(cost, 129)
        self.assertEqual(stats[1]["charged"], 0)
        self.assertEqual(full[1]["response"]["responseCache"], "exact-request-hit")
        for quota in [0, 1, 30, 63, 64, 65, 129, cost - 1, cost]:
            reference = None
            for threads in THREADS:
                with self.subTest(quota=quota, threads=threads):
                    result, stats, _ = batch(requests, threads, quota)
                    self.assertEqual([s["active"] for s in stats], [0, 0])
                    self.assertEqual([s["charged"] for s in stats], [quota, quota if quota < cost else 0])
                    if quota == cost - 1 and stats[0]["threads"] > 1:
                        self.assertGreater(stats[0]["peakWindow"], 1)
                    if quota <= 1:
                        for row in result:
                            self.assertEqual((row["status"], row["response"]["error"]["code"]),
                                             (503, "compute_budget_exhausted"))
                    elif quota < cost:
                        for row in result:
                            self.assertEqual(row["status"], 200)
                            self.assertGreater(row["response"]["searchWork"]["limited"], 0)
                            self.assertEqual(row["response"]["responseCache"], "miss")
                    else:
                        self.compare(requests, full, result)
                    if live:
                        self.compare(requests, result, isolated(requests, threads, quota))
                    if reference is None:
                        reference = result
                    else:
                        self.compare(requests, reference, result)

    def test_matrix_last_charge(self):
        req = live_matrix_cases()[0]
        requests = [req, req]
        complete, stats, _ = batch(requests, 1)
        self.assertEqual([row["status"] for row in complete], [200, 200])
        cost = stats[0]["charged"]
        for threads in THREADS:
            with self.subTest(threads=threads):
                partial, stats, _ = batch(requests, threads, cost - 1)
                for row, work in zip(partial, stats):
                    self.assertEqual((row["status"], row["response"]["error"]["code"]),
                                     (503, "compute_budget_exhausted"))
                    self.assertEqual(work["charged"], cost - 1)
                    self.assertEqual(work["active"], 0)
                exact, stats, _ = batch(requests, threads, cost)
                self.assertEqual([work["charged"] for work in stats], [cost, 0])
                self.compare(requests, complete, exact)

    def test_deadline_and_cache(self):
        for req in [quota_case(), live_matrix_cases()[0]]:
            expired = {**req, "body": {**req["body"], "_searchBudgetSeconds": 1e-9}}
            requests = [expired, req, req]
            for threads in THREADS:
                with self.subTest(path=req["path"], threads=threads):
                    result, stats, _ = batch(requests, threads)
                    self.assertEqual([row["status"] for row in result], [503, 200, 200])
                    self.assertEqual(result[0]["response"]["error"]["code"], "compute_budget_exhausted")
                    self.assertEqual(stats[0]["charged"], 0)
                    self.assertGreater(stats[1]["charged"], 0)
                    self.assertEqual(stats[2]["charged"], 0)
                    self.assertEqual(bits(stable_response(req["path"], result[1]["response"])),
                                     bits(stable_response(req["path"], result[2]["response"])))

    def test_cold_benchmark(self):
        build = {row["id"]: row["body"] for row in live_cases()}
        for name in ["panel-heavy", "rifle-riven-and-arcane"]:
            body = build[name]
            if name == "rifle-riven-and-arcane":
                body = {**body, "windowSeconds": 30, "headshotChance": .35}
            req = case(name, BUILD, body)
            reference = None
            for threads in THREADS:
                times, usage, peaks = [], [], []
                for _ in range(3):
                    result, (stats,), metrics = batch([req], threads)
                    self.assertEqual(result[0]["status"], 200)
                    self.assertEqual(stats["active"], 0)
                    self.assertLessEqual(stats["peakShards"], stats["threads"])
                    self.assertLessEqual(stats["peakWindow"], 64)
                    if stats["threads"] > 1:
                        self.assertGreater(stats["peakWindow"], 1)
                    if reference is None:
                        reference, charged = result, stats["charged"]
                    else:
                        self.compare([req], reference, result)
                        self.assertEqual(charged, stats["charged"])
                    times.append(stats["seconds"])
                    peaks.append(stats["peakShards"])
                    usage.append(metrics)
                cpu = [m["cpu_s"] for m in usage if "cpu_s" in m]
                rss = [m["rss_mib"] for m in usage if "rss_mib" in m]
                print(f"{name} T={threads} solve_s={statistics.median(times):.4f} "
                      f"peak_shards={max(peaks)} peak_batch={stats['peakWindow']} "
                      f"process_cpu_s={statistics.median(cpu) if cpu else None} "
                      f"peak_rss_mib={max(rss, default=None)} charged={charged}", flush=True)

    def test_http_cancel_busy_and_cache(self):
        port = port_if_permitted()
        if port is None:
            self.skipTest("the host denies loopback listeners")
        body = {**live_analyze_cases()[-1]["body"], "slotCount": 3, "maxFill": 3}
        token = secrets.token_hex(16)
        headers = {"X-WF-Cancel-Token": token}
        with patch.dict(os.environ, environment(4), clear=True), ready_server([str(SERVER)], port):
            # A 100 response proves admission before a second client probes the slot.
            connection = http.client.HTTPConnection(HOST, port, timeout=10)
            self.addCleanup(connection.close)
            data = json.dumps(body).encode()
            connection.putrequest("POST", ANALYZE)
            connection.putheader("Content-Length", str(len(data)))
            connection.putheader("Expect", "100-continue")
            connection.putheader("X-WF-Cancel-Token", token)
            connection.endheaders()
            stream = connection.sock.makefile("rb")
            self.addCleanup(stream.close)
            self.assertIn(b" 100 ", stream.readline())
            while stream.readline() not in (b"\r\n", b""):
                pass
            status, busy = post(port, BUILD, {})
            self.assertEqual((status, busy["error"]["code"]), (503, "engine_busy"))
            for path in ["/api/health", "/api/catalog"]:
                self.assertEqual(post(port, path, None, method="GET")[0], 200)
            self.assertEqual(post(port, "/api/compute", None, method="DELETE")[0], 404)
            connection.send(data)
            started = time.monotonic()
            self.assertEqual(post(port, "/api/compute", None, method="DELETE", headers=headers)[0], 200)
            response = connection.getresponse()
            value = json.load(response)
            if response.status == 200:
                self.assertGreater(value["searchWork"]["limited"], 0)
            else:
                self.assertEqual((response.status, value["error"]["code"]), (503, "compute_budget_exhausted"))
            self.assertLess(time.monotonic() - started, 3)
            status, fresh = post(port, ANALYZE, body)
            self.assertEqual(status, 200)
            self.assertEqual(fresh["responseCache"], "miss")
            self.assertEqual(fresh["searchWork"]["limited"], 0)
            self.assertEqual(post(port, ANALYZE, body)[1]["responseCache"], "exact-request-hit")
