"""复杂武器逐次命中、弹耗和独立异常的回归。"""

import unittest

from tests import test_phase2b_simulate as server


WEAPONS = "/Lotus/Weapons"
SAMPOTES = f"{WEAPONS}/Tenno/Melee/Hammer/DaxDuviriHammer/DaxDuviriHammerWeapon"
HARMONY = f"{WEAPONS}/Tenno/Melee/Scythe/TnChoirScythe/TnChoirScythe"
ANGSTRUM = f"{WEAPONS}/Corpus/Pistols/CrpHandRL/PrismaAngstrum"
NATARUK = f"{WEAPONS}/Tenno/Bows/Omicrus/OmicrusPlayerWep"
SOBEK = f"{WEAPONS}/Grineer/KuvaLich/LongGuns/Sobek/KuvaSobek"
CEDO = f"{WEAPONS}/Tenno/LongGuns/TnAlchemistShotgun/TnAlchemistShotgun"
FLESH = {"baseLevel": 1, "health": 1e8, "armour": 0, "shield": 0,
         "healthType": "RK_FLESH", "armourType": "RK_ARMOR", "shieldType": "RK_SHIELD",
         "factionResistance": "RK_NEUTRAL"}
TARGET = {"enemy": server.TARGET, "level": 1, "headshotChance": 0, "damageModel": "custom",
          "defenseSnapshot": FLESH, "enemyEnhancements": {"noOverguard": True, "shieldOverride": 0}}
WHITE = {"rank": 8, "stats": [{"code": code, "value": 100, "negative": True} for code in ("0", "2")]}


class ComplexWeaponTests(unittest.TestCase):
    def run_cases(self, bodies):
        cases = [{"id": key, "body": {**TARGET, **body}} for key, body in bodies.items()]
        rows = server.Phase2bSimulateTests.simulate(self, cases)
        for row in rows:
            self.assertEqual(row["status"], 200, (row["id"], row["response"].get("error")))
        return {row["id"]: row["response"] for row in rows}

    def test_sampotes_wave_hits_keep_the_slam_snapshot(self):
        def slam(distance, window, **changes):
            return {"weapon": SAMPOTES, "windowSeconds": window, "riven": WHITE, "heavyAttack": True,
                    "combatState": {"meleeRoute": "slamBullet", "meleeTargetDistance": distance}, **changes}

        bodies = {"early": slam(0, 1.34), "center": slam(0, 1.36), "outside": slam(24, 2.26),
                  "status": slam(0, 1.36, riven=None), "combo": slam(0, 1.36, comboTier=1),
                  "slam-mod": slam(0, 1.36, mods=[{"path": f"{server.MODS}/Melee/WeaponMeleeSlamDamageMod", "rank": 3}])}
        pressure = {"path": f"{server.MODS}/Melee/Expert/WeaponMeleeDamageModExpert", "rank": 10, "slot": 0}
        seismic = {"path": f"{server.MODS}/Melee/WeaponMeleeSlamDamageMod", "rank": 3, "slot": 1}
        bodies["both-mods"] = slam(0, 1.36, mods=[pressure, seismic])
        bodies["forward-both-mods"] = slam(12, 1.67, mods=[pressure, seismic])
        for i, window in enumerate((1.36, 1.67, 1.98, 2.26)):
            bodies[f"forward-{i}"] = slam(12, window)
        rows = {k: v["benchmarkTimeline"] for k, v in self.run_cases(bodies).items()}
        self.assertEqual(rows["early"]["shots"], 0)
        center = rows["center"]
        self.assertEqual(center["shots"], 1)
        self.assertEqual(center["melee"]["shockwave"], {"centerHit": True, "hitDelays": [0, 0, 0]})
        self.assertAlmostEqual(center["directWindow"], 744 + 3 * 600, places=4)
        self.assertEqual(center["procCounts"], {"PT_LIFTED": 4})
        self.assertAlmostEqual(rows["status"]["procCounts"]["DT_EXPLOSION"], .10 + 3 * .28)
        self.assertAlmostEqual(rows["combo"]["directWindow"], 2 * center["directWindow"], places=4)
        self.assertAlmostEqual(rows["slam-mod"]["directWindow"], 3 * center["directWindow"], places=3)
        self.assertAlmostEqual(rows["both-mods"]["directWindow"] / center["directWindow"], 2.65 * 3, places=6)
        for i in range(4):
            row = rows[f"forward-{i}"]
            self.assertEqual(row["melee"]["shockwave"], {"centerHit": False, "hitDelays": [.3, .6, .9]})
            self.assertEqual(row["delayedAttackEvents"], i)
            self.assertAlmostEqual(row["directWindow"], 600 * i)
            self.assertEqual(row["procCounts"].get("PT_LIFTED", 0), i)
        self.assertAlmostEqual(rows["forward-both-mods"]["directWindow"] / rows["forward-1"]["directWindow"],
                               2.65 * 3, places=6)
        self.assertEqual(rows["outside"]["directWindow"], 0)
        self.assertEqual(rows["outside"]["procCounts"], {})

    def test_glaive_recall_rolls_its_own_element_and_forced_procs(self):
        # 每种蓄力投掷在 2.8 秒内恰有一次直击和一次引爆。负触发保留强制异常。
        samples = [
            ("Corpus/Melee/Glaive/CrpGhostCatcherGlaive/CrpGhostCatcherGlaive", "DT_ELECTRICITY", .18, 1),
            ("Corpus/Melee/Glaive/CrpGlaive/CrpGlaive", "DT_ELECTRICITY", .38 + .38 * 200 / 506, 2),
            ("Infested/Melee/Glaives/PunctureGlaive/PunctureGlaiveWeapon", "DT_POISON", .30 + .34 * 162 / 402, 1),
            ("Infested/InfestedLich/Melee/CodaPathocyst/CodaPathocyst", "DT_VIRAL", .38 + .38 * 201 / 594, 1),
            ("Tenno/Melee/Glaives/PrimeGlaive/PrimeGlaiveWeapon", "DT_EXPLOSION", .34, 0),
        ]
        bodies = {}
        for path, kind, _, _ in samples:
            body = {"weapon": f"{WEAPONS}/{path}", "windowSeconds": 2.8, "heavyAttack": True,
                    "combatState": {"meleeRoute": "glaive"}}
            if "Coda" in path:
                body["innateElement"] = "DT_FIRE"
                body["innateElementValue"] = .60
            bodies[path] = body
            bodies[path + "/forced"] = dict(body, riven=WHITE)
        rows = self.run_cases(bodies)
        for path, kind, natural, forced in samples:
            with self.subTest(weapon=path):
                t = rows[path]["benchmarkTimeline"]
                self.assertEqual([e["kind"] for e in t["melee"]["events"]], ["glaiveDirect", "glaiveExplosion"])
                self.assertEqual(rows[path + "/forced"]["benchmarkTimeline"]["procCounts"].get(kind, 0), forced)
                if "Coda" in path:
                    natural /= 1.6
                self.assertAlmostEqual(t["procCounts"][kind] - forced, natural, delta=.005)

    def test_nataruk_perfect_draw_and_lex_head_events(self):
        aimed = {"weapon": server.LEX, "fireMode": 1, "windowSeconds": 2}
        bow = {"weapon": NATARUK, "windowSeconds": 4}
        rows = self.run_cases({"perfect": bow, "full": {**bow, "combatState": {"perfectCharge": False}},
                               "wave": {**aimed, "headshotChance": 1}, "body": aimed,
                               "base": {**aimed, "fireMode": 0}})
        for key, crit, mult, shots in [("perfect", .6, 2.4, 4), ("full", .5, 2.2, 3)]:
            m = rows[key]["moddedStats"]
            self.assertAlmostEqual(m["crit_chance"], crit, places=5)
            self.assertAlmostEqual(m["crit_multiplier"], mult, delta=.005)
            self.assertEqual(rows[key]["benchmarkTimeline"]["shots"], shots)
        self.assertTrue(rows["wave"]["moddedStats"]["ignore_headshot_bonus"])
        self.assertFalse(rows["base"]["moddedStats"]["ignore_headshot_bonus"])
        self.assertEqual(rows["body"]["benchmarkTimeline"]["shots"], rows["wave"]["benchmarkTimeline"]["shots"])

    def test_full_magazine_volley_and_direct_hit_transformation(self):
        body = {"weapon": ANGSTRUM, "fireMode": 0, "windowSeconds": 1}
        rows = self.run_cases({"base": body,
            "multishot": {**body, "mods": [{"path": f"{server.MODS}/Pistol/WeaponFireIterationsMod", "rank": 5}]},
            "cycle": {**body, "fireMode": 1, "windowSeconds": 10, "scenario": {"incarnonCycle": True}}})
        for key, projectiles in (("base", 3), ("multishot", 6.6), ("cycle", 3)):
            t = rows[key]["benchmarkTimeline"]
            event = t["chargeVolley"]["events"][0]
            self.assertEqual(event["loadedRounds"], 3)
            self.assertEqual(event["ammoCost"], 3)
            self.assertAlmostEqual(event["time"], .6)
            self.assertAlmostEqual(event["projectiles"], projectiles, places=5)
        self.assertEqual(rows["cycle"]["benchmarkTimeline"]["transforms"], 1)
        self.assertGreater(rows["cycle"]["benchmarkTimeline"]["shots"], 30)

    def test_progenitor_selection_sets_panel_damage_and_validates_range(self):
        body = {"weapon": SOBEK, "windowSeconds": 1}
        selection = {"damageType": "DT_POISON", "value": .25, "percent": 25}
        rows = self.run_cases({"stock": body, "toxin": {**body, "innateElement": "DT_POISON", "innateElementValue": .25},
                               "alias": {**body, "progenitorElement": "DT_POISON", "progenitorBonus": .25}})
        self.assertEqual(rows["stock"]["innateElement"]["damageType"], "DT_FIRE")
        self.assertEqual(rows["stock"]["innateElement"]["value"], .60)
        for key in ("toxin", "alias"):
            r = rows[key]
            self.assertEqual(r["innateElement"], selection)
            self.assertIn("DT_POISON", r["innateElementCandidates"])
            self.assertIn("DT_POISON", r["moddedStats"]["damage_types"])
            self.assertNotIn("DT_FIRE", r["moddedStats"]["damage_types"])
        bad = [{"id": str(i), "body": {**body, **change}} for i, change in enumerate((
            {"innateElementValue": .24}, {"innateElement": "DT_SLASH"}, {"innateElementValue": .61},
            {"weapon": server.BRATON, "innateElement": "DT_POISON"}))]
        self.assertEqual([r["status"] for r in server.Phase2bSimulateTests.simulate(self, bad)], [422] * len(bad))

    def test_harmony_detonates_each_status_once_after_the_heavy_hit(self):
        base = {"weapon": HARMONY, "heavyAttack": True, "combatState": {"meleeRoute": "combo"}}
        elements = {"DT_FIRE": ["Fire"], "DT_GAS": ["Fire", "Toxin"], "DT_POISON": ["Toxin"],
                    "DT_ELECTRICITY": ["Electricity"]}
        bodies = {"early": {**base, "windowSeconds": .8}}
        for kind, cards in elements.items():
            mods = [{"path": f"{server.MODS}/Melee/Weapon{card}DamageMod", "rank": 5, "slot": i}
                    for i, card in enumerate(cards)]
            for label, window in (("hit", .95), ("later", 2.25)):
                bodies[kind + label] = {**base, "windowSeconds": window, "mods": mods}
        bodies["kill"] = {**base, "windowSeconds": .95, "defenseSnapshot": {**FLESH, "health": 3000}}
        rows = self.run_cases(bodies)
        point = rows["kill"]["benchmarkTimeline"]["points"][-1]
        self.assertEqual(point["generation"], 1)
        self.assertEqual(point["triggerStacks"]["harmony-heavy-kill"], 1)
        self.assertEqual(rows["early"]["benchmarkTimeline"]["dotWindow"], 0)
        for kind in elements:
            t = rows[kind + "hit"]["benchmarkTimeline"]
            self.assertEqual(t["shots"], 1)
            self.assertEqual(set(t["dotByType"]), {"DT_CINEMATIC", kind})
            self.assertAlmostEqual(sum(t["dotByType"].values()), t["dotWindow"])
            self.assertEqual(t["dotByType"], rows[kind + "later"]["benchmarkTimeline"]["dotByType"])

    def test_cedo_innate_damage_tracks_fractional_status_presence(self):
        body = {"weapon": CEDO, "enemy": server.TARGET, "level": 170, "steelPath": True,
                "windowSeconds": 30, "fireMode": 0,
                "enemyEnhancements": {"noOverguard": True}}
        # 45.0.2 standalone replay with fractional status presence.
        result = server.Phase2bSimulateTests.simulate(self, [{"id": "cedo", "body": body}])[0]
        self.assertEqual(result["status"], 200, result["response"].get("error"))
        self.assertAlmostEqual(result["response"]["benchmarkTimeline"]["windowDps"], 96.5721196988359, places=6)
