#!/usr/bin/env python3
"""Overlay Public Export and PEP data on a portable snapshot."""

from __future__ import annotations

import argparse
from copy import deepcopy
import hashlib
import json
import math
from pathlib import Path
import re
import shutil
from tempfile import TemporaryDirectory


WEAPONS = (
    "Rauta Prime", "Vitrica Prime", "Vondar", "Dabormu", "Rain & Shine",
    "Corecracker", "War Prime", "Kestrel Prime", "Enkaus", "Spinnerex",
    "Tak & Lug", "Tonkkatt", "Pride", "Wrath",
)
# Parent and compatibility data for WPE-only weapons.
WEAPON_PARENTS = {
    "Rauta Prime": ("Rauta", ["SINGLESHOT", "SEMI_AUTO"]),
    "Vondar": ("Rauta", ["SEMI_AUTO"]),
    "Vitrica Prime": ("Vitrica", ["HEAVY_BLADE_STANCE"]),
    "Dabormu": ("Kronen", ["TONFA_STANCE"]),
    "Rain & Shine": ("Furax", ["FIST_STANCE"]),
    "Corecracker": ("Vasto", ["SEMI_AUTO"]),
}
MODS = (
    "Sensate Rounds", "Sensate Shell", "Sensate Shot", "Sensate Strike",
    "Sensate Barrel", "Sensate Claws", "Sensate Edge", "Caustic Induction",
    "Caustic Ruinate", "Caustic Fortuity", "Caustic Span", "Caustic Barillet",
    "Caustic Bloodlust", "Caustic Severity", "Focus Fire", "Crack Shot",
    "Overkill", "Kinbound Hornet Strike", "Kinbound Gunslinger",
    "Exploitation", "Final Mercy", "Death Sender", "Point Attraction",
)
ARCANES = {
    "Primary Darkshot": ("Rifle", "Primary Arcane", "darkshot", 1, 4),
    "Shotgun Chipflip": ("Shotgun", "Primary Arcane", "chipflip", 1, 4),
    "Secondary Dauntless": ("Pistol", "Secondary Arcane", "dauntless", 1, None),
    "Melee Scourge": ("Melee", "Melee Arcane", "scourge", 0.15, None),
}
COMPAT = {
    "Rifle": "/Lotus/Weapons/Tenno/Rifle/LotusRifle",
    "Shotgun": "/Lotus/Weapons/Tenno/Shotgun/LotusShotgun",
    "Pistol": "/Lotus/Weapons/Tenno/Pistol/LotusPistol",
    "Melee": "/Lotus/Weapons/Tenno/Melee/PlayerMeleeWeapon",
    "Archgun": "/Lotus/Weapons/Tenno/Archwing/Primary/ArchGun",
    "Archmelee": "/Lotus/Weapons/Tenno/Archwing/Melee/ArchMeleeWeapon",
    "Claws": "/Lotus/Types/Friendly/Pets/BeastPetMeleeWeaponBase",
}
PHYSICAL = {"DT_IMPACT", "DT_PUNCTURE", "DT_SLASH"}
DAMAGE_ORDER = (
    "DT_IMPACT", "DT_PUNCTURE", "DT_SLASH", "DT_FIRE", "DT_FREEZE",
    "DT_ELECTRICITY", "DT_POISON", "DT_EXPLOSION", "DT_RADIATION", "DT_GAS",
    "DT_MAGNETIC", "DT_VIRAL", "DT_CORROSIVE", "DT_RADIANT", "DT_SENTIENT",
)
PERCENT_UPGRADES = {
    "Damage": "WEAPON_DAMAGE_AMOUNT",
    "Melee Damage": "WEAPON_MELEE_DAMAGE",
    "Status Chance": "WEAPON_PROC_CHANCE",
    "Status Duration": "WEAPON_PROC_TIME",
    "Fire Rate": "WEAPON_FIRE_RATE",
    "Attack Speed": "WEAPON_FIRE_RATE",
    "Critical Chance": "WEAPON_CRIT_CHANCE",
    "Critical Damage": "WEAPON_CRIT_DAMAGE",
    "Ammo Maximum": "WEAPON_AMMO_MAX",
    "Weak Point Damage": "WEAPON_DAMAGE_WEAKPOINT",
    "Weakpoint Damage to enemies open to Mercy Kills": "RUNTIME_MERCY_WEAKPOINT_DAMAGE",
}
TRIGGERS = {
    "SEMI": "SemiAuto", "AUTO": "Auto", "HELD": "Continous",
    "BURST": "Burst", "CHARGE": "Charge",
}


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8-sig"))


def write_json(path, document):
    path.write_text(json.dumps(document, ensure_ascii=False, sort_keys=True, indent=1) + "\n", encoding="utf-8")


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def indexed(rows):
    return {row["uniqueName"]: row for row in rows}


def ranks(row):
    return [level["stats"] for level in row["levelStats"]]


def effect(upgrade, value, *, dtype="DT_ANY", operation="STACKING_MULTIPLY", symbol=""):
    supported = upgrade != "WEAPON_RANGE"
    return {
        "upgradeType": upgrade, "valuePerRank": value, "damageType": dtype, "operation": operation,
        "supported": supported, "supportedBy": ["weapon"] if supported else [], "autoType": 1,
        "symbolFilter": symbol, "validType": "", "validModifiers": [], "invalidModifiers": [],
        "validPostures": [], "validProcTypes": [],
    }


def rank_value(first, last, count, make_effect):
    step = round((last - first) / max(1, count - 1), 12)
    origin = round(first - step, 12)
    result = make_effect(step)
    if origin:
        result["rankBase"] = origin
    return result


def card_effects(row):
    levels = ranks(row)
    count = len(levels)
    for rank_lines in zip(*levels):
        first, last = rank_lines[0], rank_lines[-1]
        physical = re.match(r"\+([\d.]+)% <(DT_[A-Z_]+)_COLOR>", last)
        percent = re.fullmatch(r"\+([\d.]+)% (.+)", last)
        if physical:
            yield effect("WEAPON_PERCENT_BASE_DAMAGE_ADDED",
                         float(physical[1]) / (100 * count), dtype=physical[2])
        elif percent and percent[2] in PERCENT_UPGRADES:
            start = float(first.split("%")[0]) / 100
            final = float(percent[1]) / 100
            yield rank_value(start, final, count, lambda value: effect(PERCENT_UPGRADES[percent[2]], value))
        elif last == "Increase max stacks of <DT_PUNCTURE_COLOR>Puncture Status by +1":
            yield dict(effect("RUNTIME_TYPED_PROC_MAX_STACK", 0, dtype="DT_PUNCTURE", operation="ADD"), rankBase=1)
        elif last.endswith(" Damage to Sentients"):
            yield effect("GAMEPLAY_FACTION_DAMAGE", round(float(last.split()[0][1:]) - 1, 4) / count,
                         symbol="Sentient")
        elif last.endswith(" Range"):
            yield effect("WEAPON_RANGE", float(last.split()[0]) / count, operation="ADD")
        elif last.startswith("Weak Point hits apply Void Status"):
            seconds = [float(re.search(r"([\d.]+) sec", line)[1]) for line in rank_lines]
            yield rank_value(seconds[0], seconds[-1], count, lambda value:
                             effect("RUNTIME_WEAKPOINT_VOID_PROC", value, dtype="DT_VOID", operation="ADD"))
        else:
            raise ValueError(f"Unrecognized stat for {row['name']}: {last}")


def update_physical_mods(records, public):
    changed = 0
    for path, card in records.items():
        row = public.get(path)
        if not row or not row.get("levelStats"):
            continue
        physical = {
            e["damageType"]: e for e in card["effects"]
            if e["upgradeType"] == "WEAPON_PERCENT_BASE_DAMAGE_ADDED"
            and e["damageType"] in PHYSICAL and e.get("autoType") != 0
        }
        if not physical:
            continue
        published = {}
        for line in ranks(row)[-1]:
            match = re.match(r"\+([\d.]+)% <(DT_[A-Z_]+)_COLOR>", line)
            if match and match[2] in physical:
                published[match[2]] = float(match[1]) / (100 * (card["maxRank"] + 1))
        if not any(not math.isclose(value, physical[dtype]["valuePerRank"], abs_tol=1e-7)
                   for dtype, value in published.items()):
            continue
        for dtype, value in published.items():
            physical[dtype]["valuePerRank"] = value
        raw = dict(row, levelStats=[
            {"stats": [line for line in level if re.search(
                r"(?:% (?:Melee )?Damage|% Status Duration|Puncture Status by \+1)$", line)
                and not (line.endswith("Melee Damage") and any(
                    e["upgradeType"] == "WEAPON_MELEE_DAMAGE" for e in card["effects"]))]}
            for level in ranks(row)
        ])
        for term in card_effects(raw):
            if not any(e["upgradeType"] == term["upgradeType"] and e["damageType"] == term["damageType"]
                       for e in card["effects"]):
                card["effects"].append(term)
        changed += 1
    return changed


def new_mod(row, localized, pep):
    path = row["uniqueName"]
    internal = path.rsplit("/", 1)[-1]
    native = pep.get(path, {})
    effects = list(card_effects(row))
    card = {
        "path": path, "name": internal, "nameInternal": internal, "nameEn": row["name"],
        "nameZh": localized["name"], "nameTag": native.get("name", ""), "rarity": row["rarity"],
        "maxRank": row["fusionLimit"], "polarity": row["polarity"], "baseDrain": row["baseDrain"],
        "baseDrainEnum": None, "compatibility": native.get("compat") or COMPAT[row["compatName"]],
        "compatibilityTags": native.get("compatibilityTags", []),
        "incompatibilityTags": native.get("incompatibilityTags", []),
        "isAugment": False, "isSubUpgrade": False, "selectable": True, "supported": True,
        "support": {"warframe": False, "weapon": True}, "effects": effects, "conditionalEffects": [],
        "modFamily": path, "effectsEnByRank": ranks(row), "codexSecret": row["codexSecret"],
    }
    if native.get("icon"):
        card["icon"] = native["icon"]
    if row.get("modSet"):
        card["modSet"] = row["modSet"].rsplit("/", 1)[-1]
        card["modSetValues"] = row["modSetValues"]
    return card


def new_arcane(row, localized, pep, public_source):
    path = row["uniqueName"]
    internal = path.rsplit("/", 1)[-1]
    native = pep.get(path, {})
    category, label, kind, chance, duration = ARCANES[row["name"]]
    return {
        "path": path, "name": internal, "nameInternal": internal, "nameEn": row["name"],
        "nameZh": localized["name"], "nameTag": native.get("name", ""), "descTag": "",
        "icon": native.get("icon", ""), "maxRank": len(ranks(row)) - 1, "rarity": row["rarity"],
        "codexSecret": row["codexSecret"], "equipmentType": label,
        "compatibility": "/Lotus/Weapons/Tenno/LotusLongGun" if kind == "darkshot" else COMPAT[category],
        "effects": [], "conditionalEffects": [], "extraEffects": [], "runtimeScripts": {},
        "trigger": {"chance": chance, "duration": duration, "conditions": [kind],
                    "durationScalesWithRank": False, "maxStacks": 1},
        "support": {"complete": True, "manualState": False, "totalEffects": 1, "weaponEffects": 1},
        "effectsEnByRank": ranks(row), "descriptionSource": public_source,
    }


def damage_block(types, row, proc=None):
    total = sum(types.values())
    return {"types": types, "total": total, "shares": {k: v / total for k, v in types.items()},
            "critChance": row["criticalChance"], "critMultiplier": row["criticalMultiplier"],
            "procChance": row["procChance"] if proc is None else proc}


def new_weapon(row, localized, native, base_by_name, en_strings):
    path = row["uniqueName"]
    internal = path.rsplit("/", 1)[-1]
    template_name, tags = WEAPON_PARENTS.get(row["name"], (None, []))
    template = base_by_name.get(template_name, {})
    ancestry = [path]
    if native.get("parentName"):
        parent = native["parentName"]
        known = next((w["ancestry"] for w in base_by_name.values() if parent in w["ancestry"]), [])
        ancestry.extend(known[known.index(parent):] if known else [parent])
    elif template:
        # Class peers supply shared ancestors. Only Prime variants inherit the base weapon.
        ancestry.extend(template["ancestry"][0 if row["name"].endswith(" Prime") else 1:])
    slot = {"LongGuns": "primary", "Melee": "melee", "Pistols": "secondary",
            "SpecialItems": "secondary"}[row["productCategory"]]
    if not ancestry[1:]:
        shared = {"primary": COMPAT["Rifle"], "secondary": COMPAT["Pistol"], "melee": COMPAT["Melee"]}[slot]
        ancestry.append(shared)
    if slot == "primary" and "/Lotus/Weapons/Tenno/LotusLongGun" not in ancestry:
        ancestry.append("/Lotus/Weapons/Tenno/LotusLongGun")
    melee = slot == "melee"
    trigger = TRIGGERS.get(row.get("trigger"))
    packet = {key: val for key, val in zip(DAMAGE_ORDER, row["damagePerShot"]) if val}
    if any(row["damagePerShot"][len(DAMAGE_ORDER):]):
        raise ValueError(f"Unmapped damage type for {row['name']}")
    modes = []
    for index, behaviour in enumerate(native.get("behaviours") or [{}]):
        projectile = behaviour.get("projectile", {})
        impact = projectile.get("attack") or behaviour.get("impact", {})
        types = {k: v for k, v in impact.items() if k.startswith("DT_")} or packet
        damage = damage_block(types, row, impact.get("procChance"))
        radial = projectile.get("explosiveAttack", {})
        radial_types = {k: v for k, v in radial.items() if k.startswith("DT_")}
        if radial_types:
            damage["radial"] = dict(damage_block(radial_types, row, radial.get("procChance")),
                                    source="ExplosiveAttack")
        modes.append({
            "index": index, "isAlternateFire": index > 0 and not melee, "damage": damage,
            "ammoCost": 0 if melee else 1, "ammoType": template.get("fireModes", [{}])[0].get("ammoType", ""),
            "chargeTime": None, "falloffMinDamage": 1 if melee else 0, "falloffRange": [0, 0],
            "fireRate": row["fireRate"], "fireRateRaw": round(row["fireRate"] * 60),
            "reloadTime": row.get("reloadTime", 1), "multishot": behaviour.get("fireIterations", row.get("multishot", 1)),
            "trigger": behaviour.get("stateName", f"/Lotus/Language/Menu/Loadout_Trigger{trigger}" if trigger else ""),
        })
    tag = native.get("name", "")
    record = {
        "path": path, "name": internal, "nameInternal": internal,
        "nameEn": row["name"], "nameZh": localized["name"],
        "nameTag": tag if en_strings.get(tag) == row["name"] else "",
        "descTag": native.get("description", ""), "ancestry": ancestry,
        "compatTags": native.get("compatibilityTags", tags), "fireModes": modes,
        "fireModeSource": "public-export",
        "damagePerShot": row["damagePerShot"], "productCategory": row["productCategory"], "slot": slot,
        "gripType": template.get("gripType", "MELEE_ONE_HAND" if melee else "GUN_TWO_HAND"),
        "defaultModTemplate": None, "isIncarnon": False, "magazineSize": row.get("magazineSize", 0),
        "masteryReq": row["masteryReq"], "maxRank": 30, "omegaAttenuation": row["omegaAttenuation"],
        "primaryOmegaAttenuation": None, "variantType": native.get("variantType") or
        ("VT_PRIME" if row["name"].endswith(" Prime") else None),
        "polarities": ["AP_UNIVERSAL"] * (11 if melee else 10),
    }
    if melee:
        heavy = {key: value * row["heavyAttackDamage"] / row["totalDamage"] for key, value in packet.items()}
        record["heavyAttack"] = {
            "kind": "melee", "chargeTime": row["windUp"], "disableTime": 1,
            "components": [{"count": 1, "damage": damage_block(heavy, row), "id": "heavy-attack", "kind": "melee"}],
            "support": {"complete": False, "singleDamage": True, "timing": "public-export-wind-up"},
        }
    return record


def selected_rows(names, en, zh, records, pep=None, dictionaries=None):
    by_name = {row["name"]: row for row in en.values()}
    for name in names:
        row = by_name.get(name)
        if row is None and pep is not None:
            path, native = next(((path, native) for path, native in pep.items()
                                 if dictionaries[0].get(native.get("name")) == name), (None, None))
            if path is not None:
                row = dict(native, name=name, uniqueName=path)
                yield row, {"name": dictionaries[1][native["name"]]}
                continue
        if row is None:
            if not any(card["nameEn"] == name for card in records.values()):
                raise ValueError(f"Missing Public Export record: {name}")
            continue
        yield row, zh[row["uniqueName"]]


def sync(base, wpe, pep, out, label, extra_weapons=(), extra_mods=()):
    if base.resolve() == out.resolve() or (out.exists() and not out.is_dir()):
        raise ValueError("Output must be a directory distinct from the base export")
    manifest = read_json(base / "manifest.json")
    provenance = {"baseBuild": manifest["buildLabel"], "publicExport": {}, "publicExportPlus": {}}
    # Sidecars live outside the portable export and keep their original build label.
    sidecar_build = manifest.get("provenance", {}).get("sidecarBuild", manifest["buildLabel"])
    public = {}
    for kind in ("Weapons", "Upgrades", "RelicArcane"):
        localized = []
        for lang in ("en", "zh"):
            path = wpe / f"Export{kind}_{lang}.json"
            provenance["publicExport"][path.name] = digest(path)
            localized.append(indexed(read_json(path)[f"Export{kind}"]))
        public[kind] = localized
    plus = {}
    for name in ("ExportWeapons", "ExportUpgrades", "dict.en", "dict.zh", "ExportArcanes"):
        path = pep / f"{name}.json"
        if name == "ExportArcanes" and not path.exists():
            plus[name] = {}
            continue
        provenance["publicExportPlus"][path.name] = digest(path)
        plus[name] = read_json(path)
    documents = {}
    for file in sorted(base.glob("*.json")):
        if file.name == "manifest.json":
            continue
        body = read_json(file)
        if body.get("buildLabel") == manifest["buildLabel"]:
            body["buildLabel"] = label
        if file.name == "incarnon_defaults.json" and body.get("gameBuild") == manifest["buildLabel"]:
            body.setdefault("sourceBuild", body["gameBuild"])
            body["gameBuild"] = label
        documents[file.name] = body
    weapons, mods, arcanes = [dict((row["path"], row) for row in documents[k + ".json"]["data"])
                              for k in ("weapons", "mods", "arcanes")]
    physical_count = update_physical_mods(mods, public["Upgrades"][0])
    before = (len(weapons), len(mods), len(arcanes))
    base_by_name = {row["nameEn"]: row for row in weapons.values()}
    dictionaries = (plus["dict.en"], plus["dict.zh"])
    for row, zh in selected_rows(dict.fromkeys((*WEAPONS, *extra_weapons)), *public["Weapons"], weapons, plus["ExportWeapons"], dictionaries):
        path = row["uniqueName"]
        if path in weapons:
            weapons[path].update(nameEn=row["name"], nameZh=zh["name"], damagePerShot=row["damagePerShot"])
        else:
            weapons[path] = new_weapon(row, zh, plus["ExportWeapons"].get(path, {}), base_by_name, dictionaries[0])
    for row, zh in selected_rows(dict.fromkeys((*MODS, *extra_mods)), *public["Upgrades"], mods):
        mods.setdefault(row["uniqueName"], new_mod(row, zh, plus["ExportUpgrades"]))
    source = {"kind": "official-public-export", "path": "ExportRelicArcane_en.json",
              "sha256": provenance["publicExport"]["ExportRelicArcane_en.json"]}
    for row, zh in selected_rows(ARCANES, *public["RelicArcane"], arcanes):
        arcanes.setdefault(row["uniqueName"], new_arcane(row, zh, plus["ExportArcanes"], source))
    for card in weapons.values():
        if card["nameEn"] == "Zymos":
            card["nameZh"] = "邪莫斯"
    counts = dict(manifest["counts"])
    for key, records in (("weapons", weapons), ("mods", mods), ("arcanes", arcanes)):
        counts[key] = len(records)
        documents[key + ".json"].update(count=len(records), data=[records[p] for p in sorted(records)],
                                         provenance=provenance)
    manifest = {"buildLabel": label, "schemaVersion": manifest["schemaVersion"], "counts": counts,
                "provenance": dict(provenance, sidecarBuild=sidecar_build, inheritedFiles=sorted(set(documents) - {
                    "weapons.json", "mods.json", "arcanes.json"
                }))}
    out.parent.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix=".public-export-", dir=out.parent) as staging:
        stage = Path(staging)
        for name, document in documents.items():
            source_path = base / name
            if document == read_json(source_path):
                shutil.copyfile(source_path, stage / name)
            else:
                write_json(stage / name, document)
        write_json(stage / "manifest.json", manifest)
        out.mkdir(exist_ok=True)
        for file in sorted(stage.iterdir(), key=lambda path: path.name == "manifest.json"):
            file.replace(out / file.name)
    added = [len(records) - size for records, size in zip((weapons, mods, arcanes), before)]
    print(f"{label}: {physical_count} physical mod records updated, {added[0]} weapons, "
          f"{added[1]} mods, {added[2]} arcanes added")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("base-export", "wpe-dir", "pep-dir", "out-dir"):
        parser.add_argument(f"--{name}", required=True, type=Path)
    parser.add_argument("--build-label", required=True)
    parser.add_argument("--weapon", action="append", default=[], help="Also sync this official weapon name")
    parser.add_argument("--mod", action="append", default=[], help="Also sync this official mod name")
    args = parser.parse_args()
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]{0,79}", args.build_label) or ".." in args.build_label:
        parser.error("--build-label must be a single version label")
    sync(args.base_export, args.wpe_dir, args.pep_dir, args.out_dir, args.build_label, args.weapon, args.mod)


if __name__ == "__main__":
    main()
