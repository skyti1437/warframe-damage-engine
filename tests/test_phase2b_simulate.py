"""逐字段验收纯 Rust 模拟，以及 HTTP 与批处理共用的校验。"""

import copy
import errno
from itertools import islice
import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from tests.test_phase2a_server import (
    CONTENT_TYPE, GOLDEN, ROOT, SERVER, TIMEOUT, free_port, ready_server, request,
)
from tools.phase0_benchmark_and_record import differences


BRATON = "/Lotus/Weapons/Tenno/Rifle/BratonPrime"
ORTHOS = "/Lotus/Weapons/Tenno/Melee/Polearms/PrimePolearmWeapon"
MAGISTAR = "/Lotus/Weapons/Tenno/Melee/Maces/PaladinMace/PaladinMaceWeapon"
FRAGOR = "/Lotus/Weapons/Tenno/Melee/PrimeFragor/PrimeFragor"
LEX = "/Lotus/Weapons/Tenno/Pistols/PrimeLex/PrimeLex"
BURSTON = "/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston"
ARCANES = "/Lotus/Upgrades/CosmeticEnhancers"
GLAIVE = "/Lotus/Weapons/Tenno/Melee/Glaives/LightGlaive/LightGlaiveWeapon"
MODS = "/Lotus/Upgrades/Mods"
STANCES = "/Lotus/Weapons/Tenno/Melee/MeleeTrees"
MERCILESS = f"{ARCANES}/Offensive/PrimaryDamageOnKill"
BOAR = "/Lotus/Weapons/Tenno/Shotgun/PrimeBoar"
TARGET = "/Lotus/Types/Enemies/Duviri/Avatars/DuviriMeleeAvatar"
SIMULATE = "/api/simulate"
GOLDEN_IDS = (
    "simulate-braton-standard",
    "simulate-burston-gauge-on",
    "simulate-burston-gauge-off",
    "simulate-torid-cycle",
    "simulate-zymos-head",
    "simulate-braton-overguard",
    "simulate-braton-shield",
    "simulate-braton-lv9999",
    "simulate-magistar-light",
    "simulate-magistar-heavy",
    "simulate-magistar-slam-bullet",
    "simulate-glaive-detonation",
    "simulate-burston-loadout",
)


def standalone_status_limitations(response):
    """从冻结回执移除本期已处理的三项异常来源限制。"""
    response = copy.deepcopy(response)
    timeline = response.get("benchmarkTimeline")
    if timeline and "limitations" in timeline:
        resolved = {
            "electric-gas-latest-expired-landing-retained-unverified",
            "electric-gas-mixed-origin-kill-credit-oldest-live-source",
            "magnetic-break-ordinary-electric-source-context",
        }
        timeline["limitations"] = [item for item in timeline["limitations"] if item not in resolved]
    return response


def standalone_slam_response(entry, expected):
    """在冻结样本上应用径向基伤和震波独立乘区的预期差异。"""
    if not (entry["id"].endswith("magistar-slam-bullet") or entry["id"] == "fragor-regular-jump-slam"):
        return expected
    expected = copy.deepcopy(expected)
    deltas = json.loads(GOLDEN.with_name("radial_slam_delta.json").read_text(encoding="utf-8"))
    for path, value in deltas[entry["id"]]:
        parent = expected
        for key in path[:-1]:
            parent = parent[key]
        parent[path[-1]] = value
    return expected


def glaive_component_response(case_id, expected):
    if case_id not in ("simulate-glaive-detonation", "glaive-flight-and-heavy-efficiency", "glaive-throw",
                       "matrix-glaive-throw"):
        return expected
    result = copy.deepcopy(expected)
    delta = json.loads(GOLDEN.with_name("glaive_components_delta.json").read_text(encoding="utf-8"))[case_id]
    for path, value in delta["fields"]:
        parent = result
        for key in path[:-1]:
            parent = parent[key]
        parent[path[-1]] = value
    for field, values in delta.get("timelinePoints", {}).items():
        for index, value in values.items():
            result["benchmarkTimeline"]["points"][int(index)][field] = value
    return result


def standalone_simulate_response(entry):
    """在冻结回执上叠加已确认的独立 Rust 行为。"""
    expected = standalone_slam_response(entry, standalone_status_limitations(entry["expected"]["response"]))
    if entry["id"] != "simulate-torid-cycle":
        return glaive_component_response(entry["id"], expected)
    delta = json.loads(GOLDEN.with_name("phase1_torid_beam_delta.json").read_text(encoding="utf-8"))
    for path, value in delta:
        parent = expected
        for key in path[:-1]:
            parent = parent[key]
        parent[path[-1]] = value
    return expected


class Phase2bSimulateTests(unittest.TestCase):
    def simulate(self, cases):
        self.assertTrue(SERVER.is_file(), f"请先构建发行版独立服务：{SERVER}")
        try:
            port = free_port()
        except OSError as error:
            if error.errno not in (errno.EACCES, errno.EPERM, errno.EAFNOSUPPORT):
                raise
            with tempfile.TemporaryDirectory() as directory:
                path = Path(directory, "simulate.json")
                path.write_text(json.dumps(cases, ensure_ascii=False), encoding="utf-8")
                process = subprocess.run(
                    [str(SERVER), "--simulate-batch", str(path)], cwd=ROOT,
                    check=True, capture_output=True, timeout=TIMEOUT,
                )
            return json.loads(process.stdout)

        results = []
        with ready_server([str(SERVER)], port):
            for case in cases:
                body = json.dumps(case["body"]).encode("utf-8")
                status, headers, response = request(port, "POST", SIMULATE, body=body, length=str(len(body)))
                self.assertEqual(headers["Content-Type"], CONTENT_TYPE)
                self.assertEqual(headers["Cache-Control"], "no-store")
                results.append({"id": case["id"], "status": status, "response": response})
        return results

    def assert_public_response(self, response):
        import app
        self.assertNotIn("exportDir", response)
        # JSON serialization doubles Windows separators. Inspect the decoded
        # strings, including paths nested inside diagnostics or metadata.
        def inspect(value):
            if isinstance(value, str):
                normalized = value.replace(chr(92), "/")
                for root in (app.ROOT, app.DATASET_ROOT, app.EXPORT_DIR):
                    self.assertNotIn(root.as_posix(), normalized)
                self.assertNotRegex(normalized, r"(?:^|[\s=])[A-Za-z]:/")
            elif isinstance(value, dict):
                self.assertNotIn("exportDir", value)
                for child in value.values():
                    inspect(child)
            elif isinstance(value, list):
                for child in value:
                    inspect(child)
        inspect(response)

    def assert_same(self, expected, actual):
        self.assert_public_response(actual)
        # Historical golden receipts can still include the former export root.
        expected = {key: value for key, value in expected.items() if key != "exportDir"}
        mismatches = list(islice(differences(expected, actual), 12))
        self.assertFalse(mismatches, "\n".join(mismatches))

    def test_python_raw_simulate_responses(self):
        import app
        from tests.test_http_security import request, transport
        cases = json.loads(GOLDEN.read_text(encoding="utf-8"))["cases"]
        with transport(app.PortableHandler) as server:
            for case in cases:
                if case["id"] in GOLDEN_IDS:
                    with self.subTest(case=case["id"]):
                        status, response = request(server, SIMULATE, case["body"])
                        self.assertEqual(status, 200, response.get("error"))
                        self.assertEqual(response["buildLabel"], app.CATALOG["buildLabel"])
                        self.assert_public_response(response)

    def test_incarnon_charge_stops_on_the_killing_pellet(self):
        body = {
            "weapon": BOAR, "enemy": TARGET, "level": 1, "steelPath": False,
            "headshotChance": 1, "windowSeconds": 0.15, "fireMode": 1,
            "scenario": {"incarnonCycle": True, "combatState": {"gaugeChargingHeadshots": True}},
            "enemyEnhancements": {"noOverguard": True, "shieldOverride": 0},
            "damageModel": "custom",
            "defenseSnapshot": {"baseLevel": 1, "armour": 0, "shield": 0,
                                "healthType": "RK_FLESH", "armourType": "RK_FERRITE_ARMOR",
                                "shieldType": "RK_SHIELD"},
        }
        cases = [{"id": str(health), "body": {**body, "defenseSnapshot": {
            **body["defenseSnapshot"], "health": health}}} for health in (1, 10_000_000)]
        for result, (gauge, generations) in zip(self.simulate(cases), ((1, 1), (8, 0)), strict=True):
            self.assertEqual(result["status"], 200, result["response"])
            timeline = result["response"]["benchmarkTimeline"]
            self.assertEqual(timeline["shots"], 1)
            self.assertEqual(timeline["points"][-1]["generation"], generations)
            self.assertEqual(timeline["points"][-1]["gauge"], gauge)

    def test_cedo_reads_innate_co_from_zero_duration_status_in_the_same_shot(self):
        body = {
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/TnAlchemistShotgun/TnAlchemistShotgun",
            "enemy": TARGET, "level": 170, "steelPath": True, "headshotChance": 0,
            "windowSeconds": 0.15, "fireMode": 0,
            "enemyEnhancements": {"noOverguard": True, "shieldOverride": 0},
        }
        cases = [{"id": str(duration), "body": {**body, "riven": {
            "rank": 8, "disposition": 1, "slot": 0, "polarity": "AP_ATTACK",
            "stats": [{"code": "3", "value": duration, "negative": True}, {"code": "2", "value": 29900}],
        }}} for duration in (100, 120)]
        for result in self.simulate(cases):
            self.assertEqual(result["status"], 200, result["response"])
            stats = result["response"]["moddedStats"]
            timeline = result["response"]["benchmarkTimeline"]
            self.assertEqual((stats["multishot"], stats["status_chance"]), (6, 1))
            self.assertEqual(timeline["shots"], 1)
            self.assertEqual(timeline["procCounts"], {"DT_PUNCTURE": 6})
            self.assertEqual(timeline["dotWindow"], 0)
            self.assertAlmostEqual(timeline["directWindow"], 34.434744103252875)

    def test_magnetic_preset_activates_break_proc_with_no_natural_mag_stacks(self):
        nukor = "/Lotus/Weapons/Grineer/KuvaLich/Secondaries/Nukor/KuvaNukor"
        crewman = "/Lotus/Types/Enemies/Orokin/RifleSpacemanAvatar"
        laetum = "/Lotus/Weapons/Tenno/Zariman/Pistols/HeavyPistol/ZarimanHeavyPistol"
        gunner = "/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar"
        cases = []
        expected = {}
        for weapon, enemy, level, eximus, base_damage, electric, raw_tick in (
            (nukor, crewman, 100, False, 480000, 0, 957.5),
            (laetum, gunner, 50, True, 8500, 0, 3453.5),
            (laetum, gunner, 50, True, 3200, 165, 9151.775),
        ):
            # 用一枪破防，移除普通异常造成的持续伤害和自然叠层。
            stats = [{"code": "D", "value": base_damage},
                     {"code": "R", "value": 99.8, "negative": True},
                     {"code": "2", "value": 100, "negative": True}]
            if electric:
                stats.append({"code": "7", "value": electric})
            for magnetic in (0, 10):
                identifier = f"{level}-{electric}-{magnetic}"
                body = {
                    "weapon": weapon, "enemy": enemy, "level": level, "steelPath": True,
                    "headshotChance": 0, "armourStrip": 1.0, "windowSeconds": 5.75, "fireMode": 0,
                    "enemyEnhancements": {"eximus": eximus, "noOverguard": not eximus, "magneticStacks": magnetic},
                    "riven": {"rank": 8, "disposition": 1, "slot": 0, "polarity": "AP_ATTACK", "stats": stats},
                }
                if eximus:
                    body["incarnonChoices"] = {"tier2": "2-1", "tier3": "3-1", "tier4": "4-1", "tier5": "5-1"}
                cases.append({"id": identifier, "body": body})
                expected[identifier] = (magnetic, raw_tick)

        for result in self.simulate(cases):
            with self.subTest(case=result["id"]):
                self.assertEqual(result["status"], 200, result["response"])
                magnetic, raw_tick = expected[result["id"]]
                timeline = result["response"]["benchmarkTimeline"]
                self.assertEqual(timeline["shots"], 1)
                first = timeline["points"][0]
                self.assertEqual((first["shield"], first["overguard"]), (0, 0))
                self.assertEqual(first["stacks"]["magnetic"], magnetic)
                self.assertEqual(timeline["procCounts"], {"DT_ELECTRICITY": 1} if magnetic else {})
                dots = [(pt["time"], pt["dotDps"] * 0.25) for pt in timeline["points"] if pt["dotDps"]]
                self.assertEqual([time for time, _ in dots], [0.25 + i for i in range(6)] if magnetic else [])
                for _, damage in dots:
                    self.assertAlmostEqual(damage, raw_tick)

    def test_stug_distinguishes_born_full_from_a_merge_at_the_cap(self):
        body = {
            "weapon": "/Lotus/Weapons/Grineer/Pistols/GrineerCrossbow/GrineerGooGun",
            "enemy": TARGET, "level": 1, "steelPath": False, "headshotChance": 0, "fireMode": 2,
            "damageModel": "custom",
            "defenseSnapshot": {"health": 1e8, "baseLevel": 1, "armour": 0, "shield": 0,
                                "healthType": "RK_FLESH", "armourType": "RK_FERRITE_ARMOR", "shieldType": "RK_SHIELD"},
            "enemyEnhancements": {"noOverguard": True, "shieldOverride": 0},
        }
        # mode, multishot bonus, speed bonus, window, shots, explosion time, damage, remainder
        expected = {
            "born-full": (2, 400, -80, 1.8, 1, 1.5, 3037.5, 0),
            "fractional-overflow": (2, 440, -80, 1.8, 1, 1.5, 3037.5, .4),
            "whole-overflow": (2, 500, -80, 1.8, 1, 1.5, 3037.5, 1),
            "base-full": (0, 900, -90, 1.8, 1, 1.5, 2032.5, 0),
            "base-overflow": (0, 1100, -90, 1.8, 1, 1.5, 2032.5, 2),
            "base-full-collision": (0, 900, 0, 1.8, 2, 1.5, 2032.5, 0),
            "three-plus-three": (2, 200, 60, .5, 2, .25, 2250, 0),
            "four-plus-one": (2, 0, 60, 1.05, 5, 1.0, 2662.5, 0),
            "merge-past-original-fuse": (2, 200, -50, 1.59, 2, .8, 2250, 0),
        }
        cases = []
        for identifier, (mode, multi, speed, window, *_) in expected.items():
            stats = [{"code": "S", "value": multi}, {"code": "R", "value": abs(speed), "negative": speed < 0},
                     {"code": "0", "value": 100, "negative": True}, {"code": "2", "value": 100, "negative": True}]
            if identifier == "base-full-collision":
                stats.append({"code": "L", "value": 90, "negative": True})
            cases.append({"id": identifier, "body": {**body, "fireMode": mode, "windowSeconds": window, "riven": {
                "rank": 8, "slot": 0, "polarity": "AP_ATTACK", "disposition": 1, "stats": stats,
            }}})
        for result in self.simulate(cases):
            with self.subTest(case=result["id"]):
                self.assertEqual(result["status"], 200, result["response"])
                mode, _, _, _, shots, when, damage, remainder = expected[result["id"]]
                cap = 5 if mode == 2 else 10
                timeline = result["response"]["benchmarkTimeline"]
                self.assertEqual(timeline["shots"], shots)
                if result["id"] == "base-full-collision":
                    self.assertEqual([(p["time"], p["shots"]) for p in timeline["points"][:2]], [(.25, 1), (.5, 2)])
                    self.assertGreater(timeline["windowSeconds"], 1.75)
                lifecycle = timeline["projectileLifecycle"]
                self.assertEqual((lifecycle["explosions"], lifecycle["childProjectiles"]), (1, 5 if mode == 2 else 0))
                events = timeline["projectileEvents"]
                explosions = [event for event in events if event["kind"] == "explosion"]
                merges = [e for e in events if e["kind"] == "merge"]
                trigger = "timer" if when == 1.5 else "merge"
                self.assertEqual(explosions, [{"kind": "explosion", "time": when, "group": 1,
                                              "stacks": cap, "targetGeneration": 0, "trigger": trigger}])
                self.assertEqual([e["time"] for e in events if e["kind"] == "embed"],
                                 [0, 1] if when >= 1 else [0])
                if trigger == "timer":
                    self.assertEqual(merges, [])
                else:
                    self.assertEqual(merges[-1]["addedStacks"], 1 if result["id"] == "four-plus-one" else 2)
                self.assertAlmostEqual(timeline["directWindow"], damage)
                self.assertEqual(timeline["dotWindow"], 0.0)
                self.assertAlmostEqual(lifecycle.get("unmodeledRemainder", 0), remainder)
                self.assertEqual("stug-over-cap-projectile-remainder-unverified" in timeline["limitations"], remainder > 0)

    def test_beam_center_and_status_snapshot(self):
        phage = "/Lotus/Weapons/Infested/LongGuns/Tentacluster/InfestedShotgun"
        phantasma = "/Lotus/Weapons/Tenno/LongGuns/PrimePhantasma/PhantasmaPrimeShotgun"
        ignis = "/Lotus/Weapons/ClanTech/Chemical/FlameThrowerWraith"
        common = {"enemy": TARGET, "level": 170, "steelPath": True, "headshotChance": 0,
                  "enemyEnhancements": {"noOverguard": True}, "windowSeconds": 1}
        hunter = {"path": f"{MODS}/Sets/Hunter/PrimaryHunterMunitionsMod", "rank": 5}
        inputs = [(phage, 120, []), (phantasma, 120, []),
                  (ignis, 0, [hunter]), (ignis, 100, [hunter]), (ignis, 150, [hunter])]
        cases = [{"id": str(i), "body": {**common, "weapon": weapon, "mods": cards,
                   "riven": {"stats": [{"code": "S", "value": multishot}]} if multishot else None}}
                 for i, (weapon, multishot, cards) in enumerate(inputs)]
        results = self.simulate(cases)
        self.assertEqual([row["status"] for row in results], [200] * len(inputs), results)
        phage, phantasma, *ignis = [row["response"] for row in results]
        self.assertAlmostEqual(phage["moddedStats"]["multishot"], 14.2)
        self.assertAlmostEqual(phantasma["moddedStats"]["multishot"], 12.0)

        beams = [response["benchmarkTimeline"] for response in ignis]
        fire_counts = [row["procCounts"]["DT_FIRE"] for row in beams]
        slash_counts = [row["procCounts"]["DT_SLASH"] for row in beams]
        seeds = [row["points"][0]["heatSeedPerTick"] for row in beams]
        self.assertAlmostEqual(fire_counts[0], 2.32, places=6)
        self.assertAlmostEqual(fire_counts[1] / fire_counts[0], 2.0)
        self.assertAlmostEqual(fire_counts[2] / fire_counts[0], 2.5)
        self.assertAlmostEqual(slash_counts[0], 0.408)
        self.assertAlmostEqual(slash_counts[1], slash_counts[0])
        self.assertAlmostEqual(slash_counts[2], slash_counts[0])
        # 前两跳锁定各自的 0.2 + 0.8 * (k / 8 / 0.6)，火种子按 E[M²] 缩放。
        self.assertAlmostEqual(seeds[0], 5.7326864101767105)
        self.assertAlmostEqual(seeds[1] / seeds[0], 4.0)
        self.assertAlmostEqual(seeds[2] / seeds[0], 6.5)

    def test_kohm_spool_spends_ammo_before_reloading(self):
        common = {"weapon": "/Lotus/Weapons/Grineer/KuvaLich/LongGuns/Kohm/KuvaKohm",
                  "enemy": TARGET, "level": 170, "steelPath": True, "windowSeconds": 10,
                  "enemyEnhancements": {"noOverguard": True}}
        cases = [{"id": "pellets", "body": common},
                 {"id": "low-ammo", "body": {**common, "riven": {"stats": [
                     {"code": "L", "value": 93, "negative": True}]}}}]
        results = self.simulate(cases)
        self.assertEqual([row["status"] for row in results], [200, 200], results)
        full, limited = [row["response"]["benchmarkTimeline"] for row in results]
        self.assertEqual([shot["pellets"] for shot in full["spool"][:12]], list(range(1, 13)))
        self.assertEqual([shot["ammoCost"] for shot in full["spool"][:12]], [1, 1, 1, 2, 2, 2, 3, 3, 3, 4, 4, 4])
        self.assertAlmostEqual(full["spool"][8]["time"], 3.46, places=6)
        self.assertEqual(limited["reloads"], 2)
        self.assertEqual([shot["pellets"] for shot in limited["spool"][:9]], [*range(1, 9), 1])
        self.assertTrue(all(point["ammo"] >= 0 for point in limited["points"]))

    def test_dual_toxocyst_frenzy_tracks_headshots_and_charge_ammo(self):
        common = {
            "weapon": "/Lotus/Weapons/Infested/Pistols/InfVomitGun/InfVomitGunWep",
            "enemy": TARGET, "level": 170, "steelPath": True, "windowSeconds": 6,
            "enemyEnhancements": {"noOverguard": True, "shieldOverride": 0},
            "scenario": {"incarnonCycle": False},
        }
        cases = [{"id": label, "body": {**common, "fireMode": mode, "headshotChance": aim}}
                 for label, mode, aim in (("body", 0, 0), ("head", 0, 1), ("form-head", 1, 1))]
        cases.append({"id": "expires", "body": {**cases[1]["body"], "riven": {
            "stats": [{"code": "R", "value": 95, "negative": True}]}}})
        cases.append({"id": "fixed", "body": {**cases[0]["body"], "scenario": {
            "incarnonCycle": False, "triggerPolicy": "assumed_max"}}})
        timelines = {}
        sources = {}
        for row in self.simulate(cases):
            self.assertEqual(row["status"], 200, row["response"])
            timeline = timelines[row["id"]] = row["response"]["benchmarkTimeline"]
            sources[row["id"]] = next(s for s in timeline["triggerSeries"] if s["id"] == "dual-toxocyst-frenzy")
        self.assertEqual(sources["body"]["uptime"], 0)
        self.assertNotIn("DT_POISON", timelines["body"]["procCounts"])
        self.assertGreater(timelines["head"]["procCounts"]["DT_POISON"], 0)
        self.assertGreater(timelines["head"]["shots"], 2 * timelines["body"]["shots"])
        self.assertEqual(timelines["head"]["points"][-1]["ammo"], 11)
        self.assertEqual(timelines["form-head"]["points"][-1]["ammo"], 270 - timelines["form-head"]["shots"])
        self.assertEqual(timelines["expires"]["shots"], 1)
        self.assertEqual(sources["expires"]["series"],
                         [float(point["time"] < 3) for point in timelines["expires"]["points"]])
        self.assertEqual(sources["fixed"]["simulationMode"], "fixed")
        self.assertEqual(timelines["fixed"]["points"][-1]["ammo"], 12)

    def test_magistar_slam_base_and_heavy_riven_crit(self):
        common = {
            "weapon": MAGISTAR, "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-2"},
            "damageModel": "custom", "level": 1, "windowSeconds": 2, "headshotChance": 0,
            "defenseSnapshot": {"health": 1e8, "armour": 0, "shield": 0, "baseLevel": 1,
                                "healthType": "RK_FLESH", "armourType": "RK_ARMOR",
                                "shieldType": "RK_SHIELD", "factionResistance": "RK_NEUTRAL"},
        }
        white = {"code": "0", "value": 100, "negative": True}
        probes = {"base": [], "crit": [{"code": "0", "value": 100}], "white": [white],
                  "impact": [white, {"code": "8", "value": 100}]}
        cases = []
        for route in ("slamBullet", "combo"):
            for name, stats in probes.items():
                body = {**common, "scenario": {"heavyAttack": route == "slamBullet",
                                               "combatState": {"meleeRoute": route}}}
                if stats:
                    body["riven"] = {"stats": stats, "rank": 8}
                cases.append({"id": f"{route}-{name}", "body": body})
        rows = self.simulate(cases)
        self.assertTrue(all(row["status"] == 200 for row in rows))
        replies = {row["id"]: row["response"] for row in rows}
        # WFSim M69 的无阵营加成白字重震为 630 + 100。
        slam = replies["slamBullet-white"]["benchmarkTimeline"]
        self.assertEqual(slam["shots"], 1)
        self.assertAlmostEqual(slam["directWindow"], 730, places=4)
        self.assertAlmostEqual(replies["slamBullet-impact"]["benchmarkTimeline"]["directWindow"], slam["directWindow"])
        self.assertGreater(replies["combo-impact"]["benchmarkTimeline"]["directWindow"],
                           replies["combo-white"]["benchmarkTimeline"]["directWindow"])
        for route, multiplier in (("slamBullet", 3), ("combo", 2)):
            base = replies[f"{route}-base"]["moddedStats"]["critChance"]
            self.assertAlmostEqual(replies[f"{route}-crit"]["moddedStats"]["critChance"], base * multiplier)

    def test_magistar_duplicate_and_heat_on_heavy_slam(self):
        mods = (
            ("DualStat/FireEventMeleeMod", 3), ("WeaponCritChanceMod", 5), ("WeaponMeleeSlamDamageMod", 3),
            ("WeaponFireDamageMod", 5), ("DualStat/CorruptedHeavyDamageChargeSpeedMod", 3), ("WeaponCritDamageMod", 5),
            ("Expert/WeaponMeleeDamageModExpert", 10), ("Intermediate/WeaponStunChanceModIntermediate", 5),
        )
        common = {
            "weapon": MAGISTAR, "enemy": TARGET, "level": 170, "steelPath": True, "headshotChance": 0,
            "windowSeconds": 30, "enemyEnhancements": {"noOverguard": True},
            "scenario": {"heavyAttack": True, "combatState": {"meleeRoute": "slamBullet"}},
            "stancePath": f"{STANCES}/HammerCmbOneMeleeTree",
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-2"},
            "mods": [{"path": f"{MODS}/Melee/{name}", "rank": rank, "slot": i} for i, (name, rank) in enumerate(mods)],
            "arcanes": [{"path": f"{ARCANES}/Offensive/ReplayLightCritHits", "rank": 5}],
        }
        crit = {"rank": 8, "stats": [{"code": "0", "value": 202.5}]}
        short = {"rank": 8, "stats": [{"code": "3", "value": 90, "negative": True}]}
        probes = {"base": common, "crit": {**common, "riven": crit}, "short": {**common, "riven": short},
                  "no_arcane": {**common, "arcanes": []}, "no_arcane_crit": {**common, "arcanes": [], "riven": crit}}
        rows = self.simulate([{"id": name, "body": body} for name, body in probes.items()])
        self.assertTrue(all(row["status"] == 200 for row in rows))
        timeline = {row["id"]: row["response"]["benchmarkTimeline"] for row in rows}
        self.assertEqual(timeline["base"]["shots"], 11)
        self.assertAlmostEqual(timeline["base"]["windowDps"], 43032.96, places=2)
        self.assertAlmostEqual(timeline["crit"]["windowDps"], 34663.95, places=2)
        self.assertEqual(timeline["crit"]["windowDps"], timeline["no_arcane_crit"]["windowDps"])
        self.assertGreater(timeline["no_arcane_crit"]["killsPerMinute"], timeline["no_arcane"]["killsPerMinute"])
        self.assertGreater(timeline["base"]["dotByType"]["DT_FIRE"], 0)
        self.assertEqual(timeline["short"]["dotByType"].get("DT_FIRE", 0), 0)
        self.assertAlmostEqual(timeline["short"]["windowDps"], 7921.66, places=2)

    def test_fragor_slam_uses_radial_status_chance(self):
        common = {"weapon": FRAGOR, "enemy": TARGET, "level": 170, "windowSeconds": 2,
                  "scenario": {"heavyAttack": True, "combatState": {"meleeRoute": "slamBullet"}}}
        cases = [{"id": "base", "body": common},
                 {"id": "status", "body": {**common, "riven": {"rank": 8, "stats": [{"code": "2", "value": 100}]}}}]
        for row, expected in zip(self.simulate(cases), (0.1, 0.2), strict=True):
            self.assertEqual(row["status"], 200, row["response"])
            timeline = row["response"]["benchmarkTimeline"]
            self.assertEqual(timeline["shots"], 1)
            self.assertAlmostEqual(timeline["procCounts"]["DT_EXPLOSION"], expected)

    def test_innate_initial_combo_and_venka_top_tier(self):
        common = {"enemy": TARGET, "windowSeconds": 3}
        native = [
            (FRAGOR, 30),
            ("/Lotus/Weapons/Tenno/Melee/Fist/FuraxWraith", 20),
            ("/Lotus/Weapons/Syndicates/CephalonSuda/Melee/CSHeliocor", 20),
        ]
        cases = [{"id": weapon, "body": {**common, "weapon": weapon, "combatState": {"meleeRoute": "combo"}}}
                 for weapon, _ in native]
        venka = "/Lotus/Weapons/Tenno/Melee/PrimeVenKa/PrimeVenkaClaws"
        cases.extend([
            {"id": "stacked", "body": {**common, "weapon": FRAGOR, "heavyAttack": True, "mods": [
                {"path": f"{MODS}/Melee/DualStat/CorruptedHeavyDamageChargeSpeedMod", "rank": 3}]}},
            {"id": "top", "body": {**common, "weapon": venka, "heavyAttack": True, "comboTier": 12}},
            {"id": "invalid", "body": {**common, "weapon": venka, "comboTier": 13}},
        ])
        results = self.simulate(cases)
        self.assertEqual([row["status"] for row in results], [200] * 5 + [422], results)
        events = [row["response"]["benchmarkTimeline"]["melee"]["events"][0] for row in results[:-1]]
        self.assertEqual([hit["comboBefore"] for hit in events], [30, 20, 20, 60, 240])
        self.assertEqual([hit["combo"] for hit in events], [33, 23, 23, 0, 0])
        self.assertEqual([hit["heavyMultiplier"] for hit in events[-2:]], [4, 13])

    def test_native_mod_families_reject_fixed_conflicts(self):
        options = [
            ("/Lotus/Weapons/Grineer/LongGuns/GrnFlameSpear/GrnFlameSpear",
             "DualSource/Rifle/JavlokSwordShieldMod", "Rifle/WeaponClipMaxMod"),
            ("/Lotus/Weapons/Tenno/Bows/PrimeHuntingBow",
             "Rifle/BowMultiShotOnHitMod", "Rifle/WeaponFireIterationsMod"),
        ]
        cases = []
        for weapon, left, right in options:
            for label, cards in (("pair", (left, right)), ("legal", (left, "Rifle/WeaponDamageAmountMod"))):
                body = {"weapon": weapon, "enemy": TARGET, "windowSeconds": 1,
                        "mods": [{"path": f"{MODS}/{card}", "rank": 0} for card in cards]}
                cases.append({"id": label, "body": body})
        results = self.simulate(cases)
        self.assertEqual([row["status"] for row in results], [422, 200, 422, 200], results)
        for row in results[::2]:
            self.assertIn("同一 MOD 家族", row["response"]["error"]["message"])

    def test_shedu_partial_recharge_sustains_fire_below_break_even(self):
        body = {
            "weapon": "/Lotus/Weapons/Sentients/Shedu/SheduHeavyWeapon",
            "enemy": TARGET, "windowSeconds": 180, "level": 170,
        }
        cases = [
            {"id": "stock", "body": body},
            {"id": "slower", "body": {**body, "riven": {"stats": [
                {"code": "R", "value": 15, "negative": True},
            ]}}},
            {"id": "reload", "body": {**body, "riven": {"stats": [
                {"code": "F", "value": 100},
            ]}}},
        ]
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200] * 3, results)
        stock, slower, reload = [r["response"] for r in results]
        self.assertEqual(stock["moddedStats"]["reload_time"], 1.25)
        self.assertEqual(reload["moddedStats"]["reload_time"], 0.75)
        timeline = slower["benchmarkTimeline"]
        self.assertEqual((timeline["shots"], timeline["batteryRecharges"]), (383, 0))
        self.assertEqual(min(point["ammo"] for point in timeline["points"]), 6.0)

    def test_reconifex_perfect_magazine_loses_priority_to_silken_stride(self):
        body = {
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/TnBeltFedRifle/TnBeltFedRifleWeapon",
            "enemy": TARGET, "level": 1, "windowSeconds": 60,
            "damageModel": "custom", "defenseSnapshot": {"health": 1e7, "shield": 0,
                "armour": 0, "baseLevel": 1, "healthType": "RK_FLESH",
                "armourType": "RK_FERRITE_ARMOR", "shieldType": "RK_SHIELD"},
            "riven": {"stats": [{"code": "2", "value": 100, "negative": True}]},
        }
        cases = [
            {"id": "normal", "body": {**body, "scenario": {"perfectReload": False}}},
            {"id": "perfect", "body": {**body, "scenario": {"perfectReload": True}}},
            {"id": "priority", "body": {**body, "scenario": {"perfectReload": True},
                "externalBuffs": [{"id": "silken-stride"}, {"id": "resupply", "element": "DT_FREEZE"}]}},
        ]
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200] * 3, results)
        normal, perfect, priority = [r["response"] for r in results]
        self.assertEqual([v["moddedStats"]["reload_time"] for v in (normal, perfect, priority)], [5, 1.1, 1.1])
        normal, perfect, priority = [v["benchmarkTimeline"] for v in (normal, perfect, priority)]
        self.assertEqual(normal["procCounts"], {})
        self.assertEqual(perfect["procCounts"], {"DT_FIRE": 263.0})
        self.assertGreater(perfect["elementalAmmoDamage"]["DT_FIRE"], 0.0)
        self.assertEqual(priority["procCounts"], {"DT_POISON": 463.0})
        self.assertEqual(set(priority["elementalAmmoDamage"]), {"DT_POISON"})

    def test_zenistar_deploys_a_combo_scaled_disc(self):
        body = {"weapon": "/Lotus/Weapons/Tenno/Melee/SunDialAxe/SundialAxeWeapon",
                "enemy": TARGET, "level": 170, "windowSeconds": 12}
        cases = [{"id": str(tier), "body": {**body, "scenario": {"heavyAttack": True, "comboTier": tier,
                  "combatState": {"meleeRoute": "disc"}}}} for tier in (0, 2, 6, 11)]
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200] * 4, results)
        for row, duration in zip(results, (10, 30, 70, 120), strict=True):
            with self.subTest(case=row["id"]):
                timeline = row["response"]["benchmarkTimeline"]
                self.assertAlmostEqual(timeline["fieldDuration"], duration)
                self.assertEqual(timeline["zenistarDisc"]["deployedAttackSpeedBonus"], 0.50)
                self.assertGreater(timeline["zenistarDisc"]["auraTicks"], 0)

    def test_buzlok_beacon_marks_the_target_before_guided_fire(self):
        body = {"weapon": "/Lotus/Weapons/Grineer/LongGuns/GrnGorgSniperRifle/GrnGorgSniperRifle",
                "enemy": TARGET, "level": 170, "windowSeconds": 4, "scenario": {"aiming": True}}
        cases = [{"id": str(guided), "body": {**body, "scenario": {**body["scenario"], "beaconGuided": guided}}}
                 for guided in (False, True)]
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200, 200], results)
        normal, guided = [r["response"]["benchmarkTimeline"] for r in results]
        self.assertEqual(guided["beacon"]["flatCritChance"], 0.50)
        self.assertEqual(guided["beacon"]["events"][:2], [[0.0, "fired", 1.0], [0.0, "marked", 20.0]])
        self.assertTrue(guided["sniperCombo"]["resetsCompletely"])
        self.assertGreater(guided["directWindow"], normal["directWindow"])

    def test_onos_ramps_over_eight_ticks_then_spends_fifty_charges(self):
        weapon = "/Lotus/Weapons/Thanotech/EntratiWristGun/EntratiWristGunWeapon"
        common = {
            "weapon": weapon, "enemy": TARGET, "fireMode": 1, "windowSeconds": 4.6,
            "level": 1, "damageModel": "custom",
            "defenseSnapshot": {"health": 10000000, "shield": 0, "armour": 0, "baseLevel": 1,
                "healthType": "RK_FLESH", "armourType": "RK_FERRITE_ARMOR", "shieldType": "RK_SHIELD"},
            "riven": {"stats": [{"code": "0", "value": 100, "negative": True},
                {"code": "2", "value": 100, "negative": True}]},
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-1", "tier5": "5-1"},
        }
        cases = [{"id": "ramp", "body": common},
                 {"id": "depleted", "body": {**common, "windowSeconds": 70}},
                 {"id": "cascade", "body": {**common, "incarnonChoices": {**common["incarnonChoices"], "tier5": "5-3"}}}]
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200] * 3, results)
        ramp, depleted, cascade = [r["response"]["benchmarkTimeline"] for r in results]
        sequence = ramp["onosSequence"]["events"]
        self.assertEqual(ramp["shots"], 9)
        self.assertEqual([e["ramp"] for e in sequence[:8]], [1 + k * 0.1875 for k in range(1, 9)])
        self.assertEqual(sequence[8], {"time": 4.0, "kind": "power", "ramp": 1.0,
                                      "chargesSpent": 50.0, "chargesRemaining": 292.0})
        self.assertAlmostEqual(ramp["directWindow"], 3742.5)
        self.assertGreater(cascade["directWindow"], ramp["directWindow"])
        self.assertEqual(depleted["onosSequence"]["events"][-1]["chargesRemaining"], 0.0)
        self.assertEqual(sum(e["kind"] == "power" for e in depleted["onosSequence"]["events"]), 6)

    def test_cedo_glaive_forces_a_nonrepeating_element_at_zero_status(self):
        weapons = [
            "/Lotus/Weapons/Tenno/LongGuns/TnAlchemistShotgun/TnAlchemistShotgun",
            "/Lotus/Weapons/Tenno/LongGuns/PrimeCedo/PrimeCedoWeapon",
        ]
        common = {"enemy": TARGET, "weapon": weapons[0], "fireMode": 1, "windowSeconds": 4,
                  "level": 170, "steelPath": True, "enemyEnhancements": {"noOverguard": True}}
        cases = []
        for index, weapon in enumerate(weapons):
            for multishot in (0, 200):
                terms = [{"code": "2", "value": 100, "negative": True}]
                if multishot:
                    terms.append({"code": "S", "value": multishot})
                cases.append({"id": f"{index}-{multishot}", "body": {
                    **common, "weapon": weapon, "riven": {"stats": terms},
                }})
        results = self.simulate(cases)
        self.assertEqual([r["status"] for r in results], [200] * 4, results)
        for result, per_element in zip(results, (1, 3, 1, 3), strict=True):
            with self.subTest(case=result["id"]):
                response = result["response"]
                self.assertEqual(response["moddedStats"]["status_chance"], 0.0)
                timeline = response["benchmarkTimeline"]
                self.assertEqual(timeline["procCounts"],
                    dict.fromkeys(("DT_FIRE", "DT_FREEZE", "DT_ELECTRICITY", "DT_POISON"), per_element))
                elements = [e["element"] for e in timeline["cedoGlaive"]["sampleEvents"]]
                self.assertEqual(len(elements), 4 * per_element)
                self.assertTrue(all(a != b for a, b in zip(elements, elements[1:])))

    def test_phase0_golden(self):
        by_id = {
            case["id"]: case
            for case in json.loads(GOLDEN.read_text(encoding="utf-8"))["cases"]
            if case["path"] == SIMULATE
        }
        self.assertEqual(set(GOLDEN_IDS), set(by_id))
        cases = [{"id": key, "body": by_id[key]["body"]} for key in GOLDEN_IDS]
        results = self.simulate(cases)
        self.assertEqual([row["id"] for row in results], list(GOLDEN_IDS))
        for row in results:
            with self.subTest(case=row["id"]):
                expected = by_id[row["id"]]["expected"]
                self.assertEqual(row["status"], expected["status"], row["response"].get("error"))
                self.assert_same(standalone_simulate_response(by_id[row["id"]]), row["response"])

    def test_live_ranged_parity(self):
        import app

        cases = [
            {"id": "boar", "body": {
                "weapon": BOAR, "enemy": TARGET, "level": 170, "steelPath": True,
                "windowSeconds": 12, "enemyEnhancements": {"noOverguard": True},
            }},
            {"id": "strip-and-mixed-aim", "body": {
                "weapon": BRATON, "enemy": TARGET, "level": 72, "armourStrip": 0.47,
                "elementalArmourStrip": 0.15, "headshotChance": 0.35, "windowSeconds": 7.1,
                "combatState": {"channeling": True},
            }},
            {"id": "panel", "body": {
                "weapon": BRATON, "damageModel": "panel", "windowSeconds": 2,
            }},
            {"id": "custom", "body": {
                "weapon": BRATON, "damageModel": "custom", "level": 24,
                "headshotChance": 0.4, "windowSeconds": 8.1,
                "defenseSnapshot": {"health": 215, "shield": 300, "armour": 140,
                    "baseLevel": 4, "healthType": "RK_FLESH", "armourType": "RK_ARMOR",
                    "shieldType": "RK_SHIELD", "factionResistance": "RK_CORPUS_FACTION"},
            }},
        ]
        self.assert_live_parity(app, cases)

    def test_live_melee_and_loadout_parity(self):
        import app

        common = {"enemy": TARGET, "level": 44, "windowSeconds": 5.8}
        cases = [
            {"id": "orthos-stance-and-combo-tier", "body": {**common,
                "weapon": ORTHOS, "stancePath": f"{STANCES}/PolearmCmbOneMeleeTree",
                "comboTier": 5,
                "combatState": {"meleeRoute": "combo", "meleeCombo": "CC_GROUND"},
                "mods": [
                    {"path": f"{MODS}/Melee/Event/ComboCritChanceMod", "rank": 8, "slot": 0},
                    {"path": f"{MODS}/Melee/WeaponMeleeDamageMod", "rank": 4, "slot": 2},
                    {"path": f"{MODS}/Melee/WeaponFireRateMod", "rank": 3, "slot": 5},
                ],
            }},
            {"id": "fragor-regular-jump-slam", "body": {**common,
                "weapon": FRAGOR, "stancePath": f"{STANCES}/HammerCmbTwoMeleeTree",
                "scenario": {"heavyAttack": True, "combatState": {"meleeRoute": "slam"}},
                "mods": [
                    {"path": f"{MODS}/Melee/WeaponMeleeHeavyDamageMod", "rank": 3},
                    {"path": f"{MODS}/Melee/WeaponMeleeChargeRateMod", "rank": 4},
                    {"path": f"{MODS}/Melee/WeaponMeleeSlamDamageMod", "rank": 2},
                ],
            }},
            {"id": "glaive-flight-and-heavy-efficiency", "body": {**common,
                "weapon": GLAIVE,
                "scenario": {"heavyAttack": True, "combatState": {"meleeRoute": "glaive", "meleeTargetDistance": 17}},
                "exilus": {"path": f"{MODS}/Melee/WeaponGlaiveSpeedMod", "rank": 2},
                "mods": [{"path": f"{MODS}/Melee/WeaponGlaivePowerthrowMod", "rank": 3}],
                "riven": {"rank": 6, "stats": [{"code": "U", "value": 62}, {"code": "B", "value": 42}]},
            }},
            {"id": "braton-full-loadout", "body": {**common,
                "weapon": BRATON, "slotCount": 4, "slotPolarities": ["AP_ATTACK", "AP_DEFENSE", None, "AP_ANY"],
                "specialSlotPolarities": {"exilus": "AP_TACTIC"},
                "mods": [
                    {"path": f"{MODS}/Rifle/WeaponDamageAmountMod", "rank": 7, "slot": 0},
                    {"path": f"{MODS}/Rifle/DualStat/PoisonEventRifleMod", "rank": 2, "slot": 2},
                    {"path": f"{MODS}/Rifle/DualStat/IceEventRifleMod", "rank": 1, "slot": 3},
                ],
                "riven": {"rank": 6, "polarity": "AP_ATTACK", "slot": 1, "stats": [
                    {"code": "4", "value": 82}, {"code": "GA", "value": 38},
                    {"code": "0", "value": 72}, {"code": "F", "value": 18, "negative": True},
                ]},
                "arcanes": [{"path": MERCILESS, "rank": 3}],
                "exilus": {"path": f"{MODS}/Sets/Vigilante/PrimaryVigilanteSuppliesMod", "rank": 3},
            }},
            {"id": "braton-fixed-arcane-and-kill-stack-mod", "body": {**common,
                "weapon": BRATON, "level": 9, "windowSeconds": 9,
                "arcanes": [{"path": MERCILESS, "rank": 4, "stacks": 5, "uptime": 0.6}],
                "mods": [{"path": f"{MODS}/Rifle/WeaponStatusChanceSPMod", "rank": 8}],
            }},
            {"id": "burston-incarnon-burst-and-reload-triggers", "body": {**common,
                "weapon": BURSTON,
                "incarnonChoices": {"tier2": "2-2", "tier3": "3-2", "tier4": "4-1"},
            }},
            {"id": "fragor-sacrificial-set", "body": {**common,
                "weapon": FRAGOR,
                "mods": [
                    {"path": f"{MODS}/Sets/Sacrifice/MeleeSacrificeModA", "rank": 7},
                    {"path": f"{MODS}/Sets/Sacrifice/MeleeSacrificeModB", "rank": 8},
                ],
            }},
            {"id": "braton-deadhead-mixed-aim", "body": {**common,
                "weapon": BRATON, "level": 5, "windowSeconds": 9, "headshotChance": 0.55,
                "arcanes": [{"path": f"{ARCANES}/Offensive/PrimaryDamageOnNoMelee", "rank": 3}],
                "mods": [{"path": f"{MODS}/Rifle/WeaponDamageAmountMod", "rank": 10}],
            }},
            {"id": "lex-cryogenic-puncture", "body": {**common,
                "weapon": LEX,
                "arcanes": [{"path": f"{ARCANES}/Offensive/SecondaryColdOnPuncture", "rank": 3}],
            }},
            {"id": "lex-enervate-fixed-state", "body": {**common,
                "weapon": LEX,
                "arcanes": [{"path": f"{ARCANES}/Offensive/SecondaryCritOnHit", "rank": 4, "stacks": 7, "uptime": 0.6}],
            }},
        ]
        from wfarsenal import damage, melee_sequence

        innate_terms = damage._innate_terms
        combo = damage.ModEffect("WEAPON_MELEE_COMBO_INITIAL_BONUS", "ADD", 30.0,
                                 source_path="test:fragor-prime-initial-combo")

        def reference_terms(path, mode):
            terms = innate_terms(path, mode)
            return (*terms, combo) if path == FRAGOR else terms

        build_schedule = melee_sequence.build_schedule

        def reference_schedule(weapon, *args, **kwargs):
            schedule = build_schedule(weapon, *args, **kwargs)
            if weapon["path"] == FRAGOR and schedule and schedule["route"] in ("slam", "slamBullet"):
                # 冻结引擎从普通挥击起算。为参考重震送入相同的 10% 基础触发率。
                base_chance = weapon["fireModes"][0]["damage"]["procChance"]
                for segment in schedule["segments"]:
                    if hit := segment.get("hit"):
                        hit["procAtten"] = 0.1 / base_chance
            return schedule

        with patch.object(damage, "_innate_terms", side_effect=reference_terms), \
                patch.object(melee_sequence, "build_schedule", side_effect=reference_schedule):
            self.assert_live_parity(app, cases)

    def assert_live_parity(self, app, cases):
        results = self.simulate(cases)
        self.assertEqual([row["id"] for row in results], [case["id"] for case in cases])
        for case, row in zip(cases, results):
            with self.subTest(case=case["id"]):
                self.assertEqual(row["status"], 200, row["response"].get("error"))
                expected = json.loads(json.dumps(app.simulate_manual_payload(case["body"]), allow_nan=False))
                self.assert_public_response(expected)
                expected = standalone_slam_response(case, standalone_status_limitations(expected))
                self.assert_same(glaive_component_response(case["id"], expected), row["response"])

    def test_invalid_requests(self):
        valid = {"weapon": BRATON, "enemy": TARGET}
        invalid = {
            "weapon": {**valid, "weapon": "/Lotus/Unknown"},
            "missing-weapon": {"enemy": TARGET},
            "enemy": {**valid, "enemy": "/Lotus/Unknown"},
            "missing-enemy": {"weapon": BRATON},
            "gauge": {**valid, "scenario": {"combatState": {"gaugeChargingHeadshots": 1}}},
            "headshot": {**valid, "headshotChance": 1.5},
            "window": {**valid, "windowSeconds": 0},
            "level": {**valid, "level": 1.5},
            "negative-level": {**valid, "level": -1},
            "trigger-policy": {**valid, "scenario": {"triggerPolicy": "unknown"}},
            "mod-rank": {**valid, "mods": [{"path": f"{MODS}/Rifle/WeaponDamageAmountMod", "rank": 11}]},
            "mod-path": {**valid, "mods": [{"path": "/Lotus/Unknown"}]},
            "mod-slot": {**valid, "mods": [{"path": f"{MODS}/Rifle/WeaponDamageAmountMod", "slot": 8}]},
            "slot-polarities": {**valid, "slotPolarities": [None]},
            "arcane-uptime": {**valid, "arcanes": [{"path": MERCILESS, "uptime": 1.2}]},
            "arcane-rate": {**valid, "arcanes": [{"path": MERCILESS, "triggerRate": 5}]},
            "melee-route": {**valid, "weapon": ORTHOS, "combatState": {"meleeRoute": "unknown"}},
            "body": [],
        }
        cases = [{"id": key, "body": body} for key, body in invalid.items()]
        results = self.simulate(cases)
        self.assertEqual([row["id"] for row in results], list(invalid))
        for row in results:
            with self.subTest(case=row["id"]):
                self.assertEqual(row["status"], 422)
                self.assertEqual(set(row["response"]), {"error"})
                error = row["response"]["error"]
                self.assertEqual(set(error), {"code", "message"})
                self.assertEqual(error["code"], "invalid_request")
                self.assertIsInstance(error["message"], str)
                self.assertTrue(error["message"].strip())
