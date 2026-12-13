"""用冻结伤害部件、切换时钟与固定槽位验收单靶事件评分。"""

import json
import unittest

from tests import test_phase2b_simulate as simulate_api
from tests import test_phase3a_build as build_api
from tests import test_phase3b_analyze_matrix as matrix_api
from tests.test_complex_weapon_mechanics import TARGET, WHITE

WEAPONS = "/Lotus/Weapons"
BATTACOR = f"{WEAPONS}/Corpus/LongGuns/CrpSentExperimentRifle/CrpSentExperimentRifle"
TRUMNAS = (f"{WEAPONS}/Thanotech/ThanoRifle/ThanotechRifle",
           f"{WEAPONS}/Tenno/LongGuns/PrimeTrumna/PrimeTrumnaWeapon")
SIMULORS = (f"{WEAPONS}/Cephalon/Primary/CephPrimary/CephPrimary",
            f"{WEAPONS}/Syndicates/CephalonSuda/LongGuns/CSSimulor")
MQ = f"{WEAPONS}/Infested/LongGuns/InfCrpShockSwarm/InfCrpShockSwarmRifle"
ZYMOS = f"{WEAPONS}/Infested/Pistols/InfUzi/InfUziWeapon"
STUG = f"{WEAPONS}/Grineer/Pistols/GrineerCrossbow/GrineerGooGun"
BURSTING_MASS = f"{simulate_api.MODS}/Rifle/Event/Arbitration/InfCrpShockSwarmRifleArbitrationMod"


def target(weapon, mode, window, health=1e8, **fields):
    return {**TARGET, "weapon": weapon, "fireMode": mode, "windowSeconds": window,
            "defenseSnapshot": {**TARGET["defenseSnapshot"], "health": health}, **fields}


def isolated_riven(**bonuses):
    return {**WHITE, "stats": [*WHITE["stats"], *(
        {"code": code, "value": abs(value), "negative": value < 0} for code, value in bonuses.items())]}


def overlap(count, arrival=.2):
    return {"zymosChildOverlap": "ideal-contact", "zymosChildArrivalSeconds": arrival, "zymosChildContacts": count}


def cases(bodies):
    return [{"id": key, "body": body} for key, body in bodies.items()]


def mechanic_request(weapon, mode, **fields):
    return {"weapon": weapon, "fireMode": mode, "enemy": TARGET["enemy"], "windowSeconds": 2, **fields}


def with_analysis_card(body):
    crit_damage = 89 if body["weapon"] == ZYMOS else 119
    return {**body, "profile": "ultra", "maxFill": 1, "disposition": 1,
            "stats": [matrix_api.stat("0", 149), matrix_api.stat("1", crit_damage)]}


class Track1Tests(unittest.TestCase):
    def timelines(self, bodies):
        results = simulate_api.Phase2bSimulateTests.simulate(self, cases(bodies))
        self.assertEqual([r["id"] for r in results], list(bodies))
        for row in results:
            self.assertEqual(row["status"], 200, (row["id"], row["response"].get("error")))
        return {r["id"]: r["response"]["benchmarkTimeline"] for r in results}

    def test_battacor_earned_release_and_both_damage_components(self):
        # 穿刺只提升主射。每发主射打完 3000 血，副射能在新宿主上完整结算。
        bodies = {"hard": target(BATTACOR, 1, 4, riven=WHITE)}
        for n, end in [(1, .58), (2, .98), (3, 1.07)]:
            for aim in (0, 1):
                bodies[f"{n}-{aim}"] = target(BATTACOR, 1, end, 3000, combatState={"battacorCharges": n},
                    riven=isolated_riven(**{"9": 20000}), headshotChance=aim)
        bodies["returned"] = target(BATTACOR, 1, .75, 1, riven=WHITE)
        rows = self.timelines(bodies)
        self.assertEqual(rows["hard"]["transforms"], 0)
        self.assertEqual(rows["hard"]["directWindow"], rows["hard"]["shots"] * 66)
        self.assertTrue(all(p["form"] == "base" and p["gauge"] == 0 for p in rows["hard"]["points"]))
        for n in (1, 2, 3):
            damage = []
            for aim in (0, 1):
                t = rows[f"{n}-{aim}"]
                self.assertEqual((t["shots"], t["transforms"], t["points"][-1]["generation"]), (n + 1, 1, n))
                self.assertEqual(t["points"][-1]["ammo"], 0)
                damage.append(t["directWindow"] - n * 3000)
            # 主弹爆头倍率为 3，径向始终命中身体。两次观测分别解出两个分量。
            direct = (damage[1] - damage[0]) / 2
            self.assertEqual((direct, damage[0] - direct), (208 * n, 208 * n))
        last = rows["returned"]["points"][-1]
        self.assertEqual((last["form"], last["shots"], last["ammo"]), ("base", 3, 58))

    def test_trumna_fourth_and_fifth_primary_kill(self):
        for weapon, clip in zip(TRUMNAS, (200, 250), strict=True):
            rate = 4.666667
            end = 5 / rate + 1
            rows = self.timelines({key: target(weapon, 1, t, 1, riven=WHITE) for key, t in [
                ("four", 3.5 / rate), ("five", 4.5 / rate), ("switching", end - .005), ("alternate", end + .005)]})
            for key, kills in [("four", 4), ("five", 5), ("switching", 5)]:
                t = rows[key]
                self.assertEqual((t["transforms"], t["shots"]), (0, kills))
                self.assertEqual((t["points"][-1]["gauge"], t["points"][-1]["ammo"]), (kills, clip - kills))
            alt = rows["alternate"]
            self.assertEqual((alt["transforms"], alt["shots"], alt["points"][-1]["ammo"]), (1, 6, 0))

    def test_simulor_merge_singularity_and_manual_detonation(self):
        for weapon, low, high, blast in [(SIMULORS[0], 80, 160, 200), (SIMULORS[1], 100, 200, 240)]:
            def shot(ms, window, **state):
                return target(weapon, 0, window, riven=isolated_riven(R=-95, S=ms), combatState=state)
            rows = self.timelines({"early": shot(0, .99), "one": shot(0, 1.01), "fraction": shot(50, .2),
                "four": shot(300, 1.01), "manual": shot(300, 1.01, projectileMode="manual",
                                                         detonateAfterShots=1, detonationWaitSeconds=.6)})
            self.assertEqual(rows["early"]["directWindow"], 0)
            self.assertEqual(rows["one"]["directWindow"], blast)
            self.assertEqual(rows["one"]["projectileEvents"][-1]["time"], 1)
            self.assertAlmostEqual(rows["fraction"]["directWindow"], low + (high - low) * .5 / 4)
            for key, ticks in [("four", [.25, .5, .75, 1]), ("manual", [.25, .5])]:
                t = rows[key]
                events = t["projectileEvents"]
                self.assertEqual([e["time"] for e in events if e["kind"] == "singularity"], ticks)
                self.assertEqual(t["projectileLifecycle"]["singularities"], 1)
                self.assertEqual(t["projectileLifecycle"]["merged"], 3)
                self.assertAlmostEqual(t["directWindow"], 3 * (low + (high - low) / 4) + len(ticks) * 50
                                       + (4 * blast if key == "manual" else 0))
            self.assertEqual([(e["time"], e["trigger"]) for e in rows["manual"]["projectileEvents"]
                              if e["kind"] == "explosion"], [(.6, "manual")])

    def test_mutalist_orb_cap_expiry_and_absorbed_vector(self):
        bodies = {}
        for n in (1, 2, 3, 4):
            rv = isolated_riven(S=(n - 1) * 100, R=-99.8)
            rv["stats"] = [term for term in rv["stats"] if term["code"] != "2"]
            bodies[str(n)] = target(MQ, 1, 10.01, riven=rv)
        bodies["refresh"] = target(MQ, 1, 14.01, riven=isolated_riven(R=-95))
        for key, rank, vector in [("bare", None, True), ("empty", 5, False), ("rank0", 0, True), ("rank5", 5, True)]:
            bodies[key] = target(MQ, 1, 10.01, riven=isolated_riven(R=-99.8, D=100),
                mods=[] if rank is None else [{"path": BURSTING_MASS, "rank": rank}],
                combatState={"orbAbsorbedDamageTypes": {"DT_FIRE": 25, "DT_IMPACT": 10}} if vector else {})
        rows = self.timelines(bodies)
        for n in (1, 2, 3, 4):
            t = rows[str(n)]
            stacks = min(n, 3)
            self.assertEqual(t["shots"], 1)
            self.assertEqual(t["directWindow"], (stacks - 1) * 50 + stacks * 100)
            self.assertAlmostEqual(t["procCounts"].get("DT_ELECTRICITY", 0), (stacks - 1) * .4)
            self.assertAlmostEqual(t["procCounts"]["DT_POISON"], .4)
            self.assertEqual((t["projectileEvents"][-1]["time"], t["projectileEvents"][-1]["stacks"]), (10, stacks))
        events = rows["refresh"]["projectileEvents"]
        self.assertEqual([e["kind"] for e in events], ["deploy", "merge", "merge", "explosion"])
        for event, time in zip(events, (0, 2, 4, 14), strict=True):
            self.assertAlmostEqual(event["time"], time)
        for key, share in [("bare", 0), ("empty", 0), ("rank0", .5), ("rank5", 2)]:
            self.assertEqual(rows[key]["directWindow"], 200 + share * 35)
            self.assertEqual([e["time"] for e in rows[key]["projectileEvents"] if e["kind"] == "orbRadial"],
                             [10] if share else [])

    def test_zymos_surviving_original_host_and_callback_clock(self):
        def shot(count, window, health=1e8, aim=1, rate=-95):
            return target(ZYMOS, 0, window, health, riven=isolated_riven(R=rate), headshotChance=aim,
                          combatState=overlap(count))
        rows = self.timelines({**{f"head{n}": shot(n, 1.5) for n in (0, 1, 5)},
            "body": shot(5, 1.5, aim=0), "before-embed": shot(5, 1.099), "embed": shot(5, 1.101),
            "before-arrival": shot(5, 1.315), "arrival": shot(5, 1.318),
            "embed-kill": shot(5, 1.5, 1000), "contact-kill": shot(5, 1.5, 1090),
            "before-contact-kill": shot(5, 1.5, 1100, rate=-40)})
        for n in (0, 1, 5):
            self.assertEqual(rows[f"head{n}"]["directWindow"], 1083 + n * (23 + 333))
            self.assertEqual(rows[f"head{n}"]["procCounts"], {"DT_IMPACT": 1 + n})
        for key, damage in [("body", 84), ("before-embed", 130), ("embed", 1083), ("before-arrival", 1083),
                            ("arrival", 2863), ("embed-kill", 1000), ("contact-kill", 1090), ("before-contact-kill", 1100)]:
            self.assertEqual(rows[key]["directWindow"], damage, key)
        self.assertEqual(rows["before-contact-kill"]["shots"], 2)
        self.assertEqual(rows["before-contact-kill"]["points"][-1]["generation"], 1)

    def test_zymos_snapshots_match_reference_packets(self):
        import app

        base = target(ZYMOS, 0, 1.7, headshotChance=1, combatState=overlap(2))
        slow = {"code": "R", "value": 95, "negative": True}
        bodies = {
            "fractional-multishot": {**base, "riven": {"stats": [slow, {"code": "S", "value": 120},
                {"code": "0", "value": 100}, {"code": "1", "value": 100}, {"code": "D", "value": 65},
                {"code": "4", "value": 90}]}},
            "live-co": {**base, "riven": {"stats": [slow, {"upgradeType": "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE",
                                                            "value": .8}]}},
            "enervate": {**base, "riven": isolated_riven(R=-95), "arcanes": [
                {"path": f"{simulate_api.ARCANES}/Offensive/SecondaryCritOnHit", "rank": 5}]},
        }
        for key, row in self.timelines(bodies).items():
            reference = app.simulate_manual_payload(bodies[key])["benchmarkTimeline"]
            if key == "live-co":
                self.assertAlmostEqual(reference["directWindow"], 2000.6583452198474, places=8)
                reference["directWindow"] = 2000.878800520843
            self.assertAlmostEqual(row["directWindow"], reference["directWindow"], places=8, msg=key)
            self.assertEqual(row["procCounts"].keys(), reference["procCounts"].keys())
            for kind, count in row["procCounts"].items():
                self.assertAlmostEqual(count, reference["procCounts"][kind], msg=key)

    def test_zymos_off_matches_full_default_golden_receipt(self):
        entry = next(c for c in json.loads(simulate_api.GOLDEN.read_text())["cases"] if c["id"] == "simulate-zymos-head")
        body = entry["body"]
        default, off = simulate_api.Phase2bSimulateTests.simulate(self, cases({
            "default": body, "off": {**body, "combatState": {"zymosChildOverlap": "off"}}}))
        self.assertEqual((default["status"], off["status"]), (200, 200))
        self.assertEqual(default["response"], off["response"])
        self.assertFalse(list(simulate_api.differences(entry["expected"]["response"], off["response"])))

    def test_fixed_build_scores_match_the_same_simulated_loadout(self):
        states = [(BATTACOR, 1, {"battacorCharges": 2}), *((w, 1, {}) for w in TRUMNAS),
                  *((w, 0, {"projectileMode": "manual", "detonateAfterShots": 4}) for w in SIMULORS),
                  (MQ, 1, {"orbAbsorbedDamageTypes": {"DT_IMPACT": 300}}), (ZYMOS, 0, overlap(5)), (STUG, 2, {})]
        bodies = {w: target(w, mode, 15, 700 if w in (BATTACOR, *TRUMNAS) else 1e8,
                            headshotChance=int(w == ZYMOS), scenario={"combatState": state})
                  for w, mode, state in states}
        pinned = {w: BURSTING_MASS if w == MQ else
                  f"{simulate_api.MODS}/{'Pistol' if w in (STUG, ZYMOS) else 'Rifle'}/WeaponDamageAmountMod" for w in bodies}
        requests = cases({w: {**b, "profile": "fast", "metric": "sustainedDps", "slotCount": 1, "minFill": 1,
            "maxFill": 1, "autoExilus": False, "autoIncarnon": False, "optimizeWithArcanes": False,
            "requiredMods": [pinned[w]]} for w, b in bodies.items()})
        scores = {}
        for row in build_api.Phase3aBuildTests.build(self, requests):
            w = row["id"]
            self.assertEqual(row["status"], 200, (w, row["response"].get("error")))
            build = row["response"]["build"]
            self.assertEqual([(m["path"], m["slot"]) for m in build["mods"]], [(pinned[w], 0)])
            mod = build["mods"][0]
            bodies[w].update(slotCount=1, mods=[{k: mod[k] for k in ("path", "rank", "slot")}])
            scores[w] = build["objectiveScore"]
        for w, t in self.timelines(bodies).items():
            self.assertGreater(scores[w], 0)
            self.assertAlmostEqual(scores[w], t["killsPerMinute"], places=12, msg=w)

    def test_matrix_cache_distinguishes_contacts_and_arrival(self):
        base = {"weapon": ZYMOS, "fireMode": 0, "enemy": TARGET["enemy"], "level": 170, "headshotChance": 1,
                "windowSeconds": 2, "profile": "fast", "slotCount": 1, "minFill": 1, "maxFill": 1,
                "arcanes": [], "exilus": None, "requiredMods": [f"{simulate_api.MODS}/Pistol/WeaponDamageAmountMod"]}
        states = [overlap(0), overlap(1), overlap(5), overlap(5, 2), overlap(1)]
        results = matrix_api.Phase3bAnalyzeMatrixTests.requests(self, [
            matrix_api.case(str(i), matrix_api.MATRIX, {**base, "scenario": {"combatState": state}})
            for i, state in enumerate(states)])
        scores = []
        for row, state in zip(results, states, strict=True):
            self.assertEqual(row["status"], 200, row["response"].get("error"))
            self.assertEqual(row["response"]["evaluationScenario"]["combatState"], state)
            scores.append(row["response"]["build"]["full_dps"])
        self.assertLess(scores[0], scores[1])
        self.assertLess(scores[1], scores[2])
        self.assertEqual(scores[3:], [scores[0], scores[1]])

    def test_analyze_mechanic_fields_and_cache(self):
        single = {"battacorCharges": 1}
        full = {"battacorCharges": 3}
        manual = {"projectileMode": "manual", "detonateAfterShots": 2, "detonationWaitSeconds": .5}
        orb = {"projectileMode": "stacked", "orbAbsorbedDamageTypes": {"DT_FIRE": 25, "DT_IMPACT": 10}}
        bodies = [
            mechanic_request(BATTACOR, 1, combatState=single),
            mechanic_request(BATTACOR, 1, combatState=full),
            mechanic_request(BATTACOR, 1, scenario={"combatState": full}),
            mechanic_request(ZYMOS, 0, scenario={"combatState": overlap(2)}),
            mechanic_request(SIMULORS[0], 0, combatState=manual),
            mechanic_request(MQ, 1, combatState=orb),
        ]
        bodies.append(bodies[0])
        results = matrix_api.Phase3bAnalyzeMatrixTests.requests(self, [
            matrix_api.case(str(i), matrix_api.ANALYZE, with_analysis_card(body))
            for i, body in enumerate(bodies)])
        responses = []
        for row, body in zip(results, bodies, strict=True):
            self.assertEqual(row["status"], 200, (row["id"], row["response"].get("error")))
            response = row["response"]
            self.assertEqual(response["evaluationScenario"]["combatState"], body.get("scenario", body)["combatState"])
            responses.append(response)
        self.assertEqual([r["responseCache"] for r in (responses[0], responses[1], responses[-1])],
                         ["miss", "miss", "exact-request-hit"])
        hashes = [r["contextHash"] for r in responses]
        self.assertNotEqual(hashes[0], hashes[1])
        self.assertEqual(hashes[1], hashes[2])
        self.assertEqual(hashes[0], hashes[-1])
        scores = [r["baseline"]["objectiveScore"] for r in responses]
        self.assertNotEqual(scores[0], scores[1])
        self.assertEqual(scores[1], scores[2])
        self.assertEqual(scores[0], scores[-1])

    def test_generated_events_are_bounded_before_expansion(self):
        requests = cases({
            "orbs": target(SIMULORS[0], 0, 2, riven=isolated_riven(S=1e15, R=-95),
                           combatState={"projectileMode": "isolated"}),
            "contacts": target(ZYMOS, 0, 1.7, riven=isolated_riven(S=400000, R=-95),
                               headshotChance=1, combatState=overlap(5, 0)),
        })
        for row in simulate_api.Phase2bSimulateTests.simulate(self, requests):
            self.assertEqual(row["status"], 422)
            self.assertIn("limit", row["response"]["error"]["message"])

    def test_shared_validation_rejects_invalid_mechanic_fields(self):
        bodies = []
        for state in ({"zymosChildOverlap": "ideal-contact"}, overlap(-1), overlap(6), overlap(True),
                      overlap(1.5), overlap(1, -1), overlap(1, 601), overlap(1, "0.1"),
                      {"zymosChildOverlap": "off", "zymosChildContacts": 1}):
            bodies.append(mechanic_request(ZYMOS, 0, scenario={"combatState": state}))
        for value in (0, 4, True, "2", 1.5):
            bodies.append(mechanic_request(BATTACOR, 1, combatState={"battacorCharges": value}))
        for vector in ({}, [], {"DT_FIRE": -1}, {"DT_FIRE": True}, {"unknown": 10}):
            bodies.append(mechanic_request(MQ, 1, combatState={"orbAbsorbedDamageTypes": vector}))
        for state in ({"projectileMode": "manual"}, {"projectileMode": "manual", "detonateAfterShots": 21},
                      {"projectileMode": "manual", "detonateAfterShots": 1, "detonationWaitSeconds": 601}):
            bodies.append(mechanic_request(SIMULORS[0], 0, combatState=state))
        bodies.extend([
            mechanic_request(BATTACOR, 1, combatState={"battacorCharges": False}, scenario={"combatState": {}}),
            mechanic_request(BATTACOR, 0, combatState={"battacorCharges": 2}, scenario={"combatState": {}}),
            mechanic_request(SIMULORS[0], 0, combatState={"battacorCharges": 2}),
            mechanic_request(BATTACOR, 1, combatState=overlap(1)),
            mechanic_request(BATTACOR, 1, combatState={"zymosChildOverlap": "off"}),
            mechanic_request(MQ, 0, combatState={"orbAbsorbedDamageTypes": {"DT_FIRE": 0}}),
            mechanic_request(SIMULORS[0], 0, combatState={"orbAbsorbedDamageTypes": {"DT_FIRE": 10}}),
            mechanic_request(MQ, 1, combatState={"projectileMode": "manual", "detonateAfterShots": 1}),
            mechanic_request(MQ, 0, combatState={"projectileMode": "isolated"}),
            mechanic_request(BATTACOR, 1, battacorCharges=2),
        ])
        requests = [matrix_api.case(f"{path}-{i}", path, with_analysis_card(body) if path == matrix_api.ANALYZE else body)
                    for path in (simulate_api.SIMULATE, build_api.BUILD, matrix_api.ANALYZE, matrix_api.MATRIX)
                    for i, body in enumerate(bodies)]
        for row in matrix_api.Phase3bAnalyzeMatrixTests.requests(self, requests):
            self.assertEqual(row["status"], 422, row["id"])
            self.assertEqual(row["response"]["error"]["code"], "invalid_request", row["id"])
