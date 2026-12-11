use super::{named, num, rows, text, truth, request::{Request, Scenario}, SimResult};
use crate::data::{EngineData, BUILD_LABEL};
use serde_json::{json, Value};
use std::{cell::RefCell, ops::Deref, rc, sync::{Arc, OnceLock}};
// Keep the existing effect setters source-compatible with the mechanics module.
// Their copy-on-write pointer and resettable row now use synchronized storage.
use std::sync::{Arc as Rc, OnceLock as OnceCell};
use wfcore_lib::{
    fx::FxHashMap, mods::{self, ClassifiedEffect, EffectInput, ModdedFields, ModsPrep, Num, Row},
    pymath::psum, replay::{Stats, Types}, tables::{self, Core},
};

#[derive(Clone)]
pub(super) struct Effect {
    pub value: f64,
    pub double_on_heavy_melee: bool,
    pub condition: Option<String>,
    definition: Arc<EffectDefinition>,
}

impl Deref for Effect {
    type Target = EffectDefinition;

    fn deref(&self) -> &EffectDefinition { &self.definition }
}

#[derive(Clone)]
pub(super) struct EffectDefinition {
    row: OnceLock<Arc<Row>>,
    pub upgrade: String,
    pub operation: String,
    pub dtype: Option<String>,
    pub symbol: Option<String>,
    valid_type: Option<String>,
    pub source: String,
    pub required: Vec<String>,
    excluded: Vec<String>,
    postures: Vec<String>,
    proc_types: Vec<String>,
    pub runtime_chance: Option<f64>,
    runtime_kind: Option<String>,
    runtime_damage_type: Option<String>,
    runtime_threshold: Option<f64>,
    runtime_multiplier: f64,
    auto_type: Value,
    check_type: Value,
}

impl Effect {
    pub(in crate::simulate) fn prepare_row(&self) { self.row(); }

    pub fn export(raw: &Value, source: &str) -> Self {
        let string = |key: &str| raw[key].as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        Self {
            value: num(&raw["valuePerRank"]),
            double_on_heavy_melee: false,
            condition: string("conditionTag"),
            definition: Arc::new(EffectDefinition {
                row: OnceLock::new(),
                upgrade: string("upgradeType").unwrap_or_else(|| "NONE".into()),
                operation: string("operation").unwrap_or_else(|| "ADD".into()),
                dtype: raw["damageType"].as_str().map(str::to_owned), symbol: string("symbolFilter"),
                valid_type: string("validType"), source: source.into(),
                required: strings(&raw["validModifiers"]), excluded: strings(&raw["invalidModifiers"]),
                postures: strings(&raw["validPostures"]), proc_types: strings(&raw["validProcTypes"]),
                runtime_chance: raw["runtimeChance"].as_f64(), runtime_kind: string("runtimeKind"),
                runtime_damage_type: string("runtimeDamageType"), runtime_threshold: raw["runtimeThreshold"].as_f64(),
                runtime_multiplier: raw["runtimeMultiplier"].as_f64().unwrap_or(1.0),
                auto_type: raw["autoType"].clone(), check_type: raw["checkTypeOnInstall"].clone(),
            }),
        }
    }

    pub fn set_upgrade(&mut self, upgrade: &str) {
        let definition = Rc::make_mut(&mut self.definition);
        definition.upgrade = upgrade.to_owned();
        definition.row = OnceCell::new();
    }

    pub fn use_original_galvanized_multishot_base(&mut self, original: f64) {
        if self.source == "/Lotus/Upgrades/Mods/Rifle/WeaponFireIterationsSPSubMod"
            && self.upgrade == "WEAPON_FIRE_ITERATIONS" && self.operation == "STACKING_MULTIPLY" {
            let definition = Rc::make_mut(&mut self.definition);
            definition.operation = "ADD".into();
            definition.row = OnceCell::new();
            self.value *= original;
        }
    }

    pub fn clear_runtime_chance(&mut self) {
        let definition = Rc::make_mut(&mut self.definition);
        definition.runtime_chance = None;
        definition.row = OnceCell::new();
    }

    fn row(&self) -> &Arc<Row> {
        self.row.get_or_init(|| Arc::new(EffectInput {
            upgrade: self.upgrade.clone(), operation: self.operation.clone(), value: 0.0,
            damage_type: self.dtype.clone(), symbol: self.symbol.clone(), source: Some(self.source.clone()),
            runtime_kind: self.runtime_kind.clone(), runtime_damage_type: self.runtime_damage_type.clone(),
            runtime_chance: self.runtime_chance, runtime_threshold: self.runtime_threshold, runtime_multiplier: self.runtime_multiplier,
        }.into()))
    }

    pub fn last_multishot(value: f64, operation: &str) -> Self {
        Self::export(&json!({"upgradeType":"WEAPON_FIRE_ITERATIONS", "operation": operation, "valuePerRank": value}),
            "incarnon:last-round-multishot")
    }

    pub fn display(&self) -> Value {
        json!({"upgradeType": self.upgrade, "damageType": self.dtype, "operation": self.operation, "value": self.value})
    }

    pub fn with_condition(mut self, condition: &Value) -> Self {
        self.condition = condition["conditionTag"].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        self
    }

    fn payload(&self) -> Value {
        json!({"upgrade_type": self.upgrade, "operation": self.operation, "value": self.value,
            "damage_type": self.dtype, "symbol_filter": self.symbol, "supported": true, "valid_type": self.valid_type,
            "valid_modifiers": self.required, "invalid_modifiers": self.excluded, "valid_proc_types": self.proc_types,
            "valid_postures": self.postures, "auto_type": self.auto_type, "check_type_on_install": self.check_type,
            "source_path": self.source, "condition_tag": self.condition, "runtime_kind": self.runtime_kind,
            "runtime_damage_type": self.runtime_damage_type, "runtime_chance": self.runtime_chance, "runtime_threshold": self.runtime_threshold,
            "runtime_multiplier": self.runtime_multiplier})
    }

    pub(super) fn classify(&self, index: usize, req: &Request<'_>, heavy: bool) -> ClassifiedEffect {
        let weapon = req.weapon;
        let fits = self.valid_type.as_ref().is_none_or(|name| {
            let name = name.trim_end_matches('/');
            text(&weapon["path"]).trim_end_matches('/') == name
                || rows(&weapon["ancestry"]).iter().any(|v| text(v).trim_end_matches('/') == name)
        });
        let (status, message, unsupported) = if !self.row().is_supported() && self.upgrade != super::mod_runtime::CONSECUTIVE_DAMAGE {
            let reason = match self.upgrade.as_str() {
                "WEAPON_DAMAGE_CONVERSION" => "damage-conversion-phase-unverified",
                "WEAPON_DAMAGE_TYPE_BIAS" => "damage-type-bias-phase-unverified",
                "WEAPON_MULTISHOT" => "no-observed-raw-sample",
                _ => "no-handler",
            };
            (1, Some(format!("{}: unsupported[{reason}]", self.source)), Some(self.upgrade.clone()))
        } else if !fits && !(weapon["slot"] == "arch_gun" && super::arcane::archgun_scope(&self.source, self.valid_type.as_deref().unwrap_or(""))) {
            (2, None, None)
        } else if let Some(reason) = self.rejection(req, heavy) {
            (3, Some(format!("{}: {reason}", self.source)), None)
        } else {
            (0, None, None)
        };
        ClassifiedEffect {
            index, status, message, unsupported,
            row: Arc::clone(self.row()),
        }
    }

    pub fn rejection(&self, req: &Request<'_>, heavy: bool) -> Option<String> {
        if !matches!(self.operation.as_str(), "ADD" | "ADD_BASE" | "SET" | "SET_BASE" | "MULTIPLY" | "STACKING_MULTIPLY") {
            return Some(format!("cannot evaluate operation {}", self.operation));
        }
        if let Some(symbol) = &self.symbol {
            let valid = match self.upgrade.as_str() {
                "GAMEPLAY_FACTION_DAMAGE" => true,
                "WEAPON_VICTIM_CRIT_CHANCE" | "WEAPON_VICTIM_CRIT_DAMAGE" => symbol == "VictimFullHealthShield",
                "WEAPON_VICTIM_DAMAGE_AMOUNT" => symbol == "VictimLessThanHalfHealth",
                "WEAPON_CRIT_CHANCE_BODY_PART" => matches!(symbol.as_str(), "TORSO" | "HEAD" | "ARM_LEFT" | "ARM_RIGHT" | "LEG_LEFT" | "LEG_RIGHT"),
                _ => false,
            };
            if !valid { return Some(format!("cannot evaluate symbol filter {symbol}")); }
        }
        if !req.melee {
            if self.upgrade == "WEAPON_MELEE_DAMAGE" { return Some("requires a melee or arch-melee weapon".into()); }
            if self.upgrade.starts_with("WEAPON_MELEE_COMBO_")
                || matches!(self.upgrade.as_str(), "WEAPON_MELEE_HEAVY_CHARGE_SPEED" | "WEAPON_MELEE_SLAM_DAMAGE_BONUS") {
                return Some("requires a melee weapon".into());
            }
        }
        for (modifiers, excluding) in [(&self.required, false), (&self.excluded, true)] {
            for modifier in modifiers {
                let active = match modifier.as_str() {
                    "PM_AIM" => req.scenario.aiming,
                    "PM_HEAVY_MELEE" => heavy,
                    _ => return Some(format!("cannot evaluate {} modifier {modifier}", if excluding { "invalid" } else { "valid" })),
                };
                if active == excluding { return Some(format!("{} modifier {modifier}", if excluding { "excludes" } else { "requires" })); }
            }
        }
        if !self.proc_types.is_empty() && self.upgrade != "WEAPON_CRIT_CHANCE_IF_VICTIM_PROC_ACTIVE" {
            return Some(format!("cannot evaluate proc type {}", self.proc_types.join(",")));
        }
        if !self.postures.is_empty() { return Some(format!("cannot evaluate posture {}", self.postures.join(","))); }
        None
    }
}

fn strings(value: &Value) -> Vec<String> {
    match value.as_str() {
        Some(s) if !s.is_empty() => vec![s.to_owned()],
        _ => rows(value).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
    }
}

fn close(a: f64, b: f64) -> bool { (a - b).abs() <= 1e-6 }

fn is_placeholder_none(raw: &Value) -> bool {
    text(&raw["upgradeType"]) == "NONE" && num(&raw["valuePerRank"]) == 0.0
}

fn condition_names(condition: &Value) -> Vec<&str> {
    rows(&condition["conditions"]).iter().map(|v| text(v).rsplit('/').next().unwrap_or_default()).collect()
}

/// 脚本明确读取的玩家状态。返回触发层数；未识别的脚本返回 None，状态未满足时返回 Some(0.0)。
fn actor_gate(condition: &Value, scenario: &Scenario<'_>, weapon: &Value) -> Option<f64> {
    let script = &condition["runtimeScripts"]["apply"];
    let state_at = |key| scenario.state.and_then(|v| v.get(key)).unwrap_or(&Value::Null);
    let name = text(&script["Script"]);
    if script["Function"] == "StartMod" {
        return match name {
            "/Lotus/Scripts/Mods/ChannelAbilityMod.lua" => Some(f64::from(truth(state_at("channeling")))),
            "/Lotus/Scripts/Mods/RequireOvershields.lua" => Some(f64::from(truth(state_at("overshields")))),
            "/Lotus/Scripts/Mods/RequireArmor.lua" => script["_minArmorRequired"].as_f64()
                .filter(|min| min.is_finite() && *min >= 0.0)
                .map(|min| f64::from(!state_at("frameArmor").is_null() && num(state_at("frameArmor")) >= min)),
            "/Lotus/Scripts/Mods/RequireEnergyPool.lua" => script["_minEnergyPoolRequired"].as_f64()
                .filter(|min| min.is_finite() && *min >= 0.0)
                .map(|min| f64::from(!state_at("energyPool").is_null() && num(state_at("energyPool")) >= min)),
            "/Lotus/Scripts/Mods/RequireSprintSpeed.lua" => script["_minSpeedMultiplier"].as_f64()
                .filter(|min| min.is_finite() && *min >= 0.0)
                .map(|min| f64::from(!state_at("sprintMultiplier").is_null() && num(state_at("sprintMultiplier")) >= min)),
            "/Lotus/Scripts/Mods/RequireEnemyCount.lua" => {
                let radius = script["_enemyRange"].as_f64().filter(|v| v.is_finite() && *v > 0.0)?;
                let per = script["_enemyPerStack"].as_f64().filter(|v| v.is_finite() && *v > 0.0)?;
                let maximum = script["_maxStacks"].as_f64().filter(|v| v.is_finite() && *v > 0.0)?;
                let enemies = state_at("nearbyEnemies").as_f64();
                let state_radius = state_at("nearbyRadius").as_f64().unwrap_or(f64::INFINITY);
                if enemies.is_none() || state_radius > radius {
                    Some(0.0)
                } else {
                    Some((enemies.unwrap() / per).floor().min(maximum).max(0.0))
                }
            }
            _ => None,
        };
    }
    if matches!(name,
        "/Lotus/Scripts/Mods/UnlockAltMelee.lua"
        | "/Lotus/Scripts/WeaponAttachments/ZarimanDagger.lua"
        | "/Lotus/Scripts/WeaponAttachments/ZarimanTonfaWeapon.lua")
        && script["Function"] == "OnActivateVoidMode"
        && rows(&condition["effects"]).iter().all(|e| matches!(text(&e["upgradeType"]),
            "NONE" | "WEAPON_MELEE_DAMAGE" | "WEAPON_RANGE" | "WEAPON_FIRE_RATE"
            | "AVATAR_SPRINT_SPEED" | "AVATAR_PARKOUR_BOOST")) {
        return Some(f64::from(truth(state_at("incarnonMeleeActive"))));
    }
    if name == "/Lotus/Scripts/Mods/OnSelectiveSlotEquipped.lua" && script["Function"] == "OnUpgradeApplied" {
        let required: Vec<&str> = ["_equippedRifleWeaponType", "_equippedPistolWeaponType", "_equippedMeleeWeaponType"]
            .into_iter().filter_map(|k| script[k].as_str().filter(|s| !s.is_empty())).collect();
        let empty: Vec<&str> = rows(&script["_unequippedSlots"]).iter().filter_map(Value::as_str).collect();
        if required.is_empty() && empty.is_empty() { return None; }
        if state_at("equippedWeapons").is_null() && !required.is_empty() { return Some(0.0); }
        let mut available: std::collections::HashSet<&str> = rows(state_at("equippedWeapons")).iter()
            .filter_map(Value::as_str).collect();
        available.extend(rows(&weapon["ancestry"]).iter().filter_map(Value::as_str));
        if let Some(wp) = weapon["path"].as_str().filter(|s| !s.is_empty()) { available.insert(wp); }
        let empty_slots = rows(state_at("emptySlots"));
        let has_required = required.iter().all(|p| available.contains(p));
        let has_empty = empty.iter().all(|slot| {
            let mapped = match *slot {
                "LONG_GUN_SLOT" => Some("primary"),
                "PISTOL_SLOT" => Some("secondary"),
                "MELEE_SLOT" => Some("melee"),
                _ => None,
            };
            mapped.is_some_and(|want| empty_slots.iter().any(|v| v == want))
        });
        return Some(f64::from(has_required && has_empty));
    }
    if name == "/Lotus/Scripts/Mods/NoEnemiesInRangeBuff.lua" && script["Function"] == "ApplyUpgrade"
        && script["_upgradeType"] == "WEAPON_FIRE_ITERATIONS" && script["_operation"] == "STACKING_MULTIPLY" {
        let ([term], [range], [value]) = (rows(&condition["effects"]),
            rows(&script["_rangeRequired"]), rows(&script["_values"])) else { return None; };
        let radius = range.as_f64().filter(|radius| *radius > 0.0)?;
        if term["upgradeType"] != script["_upgradeType"] || term["operation"] != script["_operation"]
            || (num(&term["valuePerRank"]) - num(value)).abs() >= 1e-8 {
            return None;
        }
        let ok = if let Some(distance) = scenario.nearest {
            distance > radius
        } else {
            state_at("nearbyEnemies").as_u64() == Some(0) && num(state_at("nearbyRadius")) >= radius
        };
        return Some(f64::from(ok));
    }
    if name == "/Lotus/Upgrades/Mods/ModOnAimGlideOrSlide.lua" && script["Function"] == "ModApplied"
        && script["_mustMatchWeapon"] == 1 && script["_upgradeType"] == "WEAPON_AMMO_CONSUME_RATE"
        && script["_stackingMode"] == "ADD" && rows(&condition["effects"]).len() == 1
        && (num(&condition["effects"][0]["valuePerRank"]) - num(&script["_value"])).abs() < 1e-8 {
        return Some(f64::from(truth(state_at("aimGliding")) || truth(state_at("sliding"))));
    }
    None
}

fn incarnon_stat_conversion(branch: &Value) -> Option<Effect> {
    if !rows(&branch["conditionalEffects"]).is_empty() { return None; }
    let [script_row] = rows(&branch["runtimeScripts"]) else { return None; };
    let [effect] = rows(&branch["effects"]) else { return None; };
    if !is_placeholder_none(effect) { return None; }
    let script = &script_row["apply"];
    if script["Script"] != "/Lotus/Scripts/Mods/WeaponAddBaseStatForModdedStat.lua"
        || script["Function"] != "OnUpgradeApplied" || script["_isDynamic"] != 1 {
        return None;
    }
    let (source, target) = (text(&script["_sourceModdedStatType"]), text(&script["_targetBaseStatType"]));
    let (fraction, maximum) = (script["_bonusPercentage"].as_f64()?, script["_bonusMaxCap"].as_f64()?);
    let valid = (source == "WEAPON_PROC_CHANCE" && target == "WEAPON_CRIT_CHANCE" && close(fraction, 0.25) && close(maximum, 0.35))
        || (source == "WEAPON_CRIT_CHANCE" && target == "WEAPON_PROC_CHANCE" && close(fraction, 0.30) && close(maximum, 0.40));
    if !valid { return None; }
    Some(Effect::export(&json!({
        "upgradeType": "RUNTIME_INCARNON_STAT_CONVERSION",
        "operation": "ADD",
        "valuePerRank": fraction,
        "runtimeKind": source,
        "runtimeDamageType": target,
        "runtimeThreshold": maximum,
    }), text(&branch["path"])))
}

fn torid_field_duration(branch: &Value) -> Option<f64> {
    let path = "/Lotus/Weapons/ClanTech/Bio/ToridIncarnonEvolutions/ToridEvoTier2B";
    if branch["path"] != path || !rows(&branch["conditionalEffects"]).is_empty() || truth(&branch["unresolvedReferences"]) {
        return None;
    }
    let [effect] = rows(&branch["effects"]) else { return None; };
    if !is_placeholder_none(effect) || effect["operation"] != "ADD" { return None; }
    let [row] = rows(&branch["runtimeScripts"]) else { return None; };
    let script = &row["apply"];
    if row["sourcePath"] == path && !truth(&row["unapply"])
        && script["Script"] == "/Lotus/Scripts/Mods/ProjectileEmbedTimeOnCondition.lua"
        && script["Function"] == "GiveUpgrade"
        && script["_embedDurationMultiplier"] == 2 && script["_emissionTimeDelta"] == 0 {
        Some(2.0)
    } else { None }
}

fn miter_charge_aoe(branch: &Value) -> Option<(f64, f64, f64)> {
    if branch["path"] != "/Lotus/Weapons/Grineer/LongGuns/GrineerSawbladeGun/MiterIncarnonEvolutions/MiterEvoTier3A" {
        return None;
    }
    let [row] = rows(&branch["runtimeScripts"]) else { return None; };
    let script = &row["apply"];
    if script["Script"] == "ProjectileIndexOnExtraCharge.lua" && script["Function"] == "StartMod" {
        Some((700.0, 5.0, 1.0))
    } else { None }
}

#[derive(Clone)]
pub(super) struct AmmoRestore {
    pub kind: String,
    pub chance: f64,
    pub fraction: f64,
    pub amount: f64,
    pub once_per_shot: bool,
    pub victim_proc_type: Option<String>,
}

fn ammo_restore_configuration(branch: &Value) -> Option<AmmoRestore> {
    let path = text(&branch["path"]);
    for condition in rows(&branch["conditionalEffects"]) {
        let script = &condition["runtimeScripts"]["apply"];
        let event = &condition["nativeEvent"];
        if path == "/Lotus/Upgrades/Evolutions/Rifle/EvoRifleInstantReloadChanceOnHeadshot"
            && script["Script"] == "/Lotus/Scripts/WeaponAttachments/ZarimanHeavyRifle.lua"
            && script["Function"] == "GiveInstantReloadOnHeadshotUpgrade"
            && close(num(&condition["chance"]), 0.2) {
            return Some(AmmoRestore {
                kind: "on-headshot-kill".into(), chance: 0.2, fraction: 1.0, amount: 0.0,
                once_per_shot: false, victim_proc_type: None,
            });
        }
        if script["Script"] == "/Lotus/Scripts/Mods/InstantReloadOnCondition.lua"
            && script["Function"] == "StartMod"
            && matches!(text(&event["kind"]), "on-headshot" | "on-kill")
            && close(num(&script["_amountPct"]), 1.0)
            && script["_customChance"] == 1 && !truth(&script["_customChanceScaleWithLevel"])
            && !truth(&script["_chanceIncrease"]) && !truth(&script["_specificAmount"]) {
            return Some(AmmoRestore {
                kind: text(&event["kind"]).into(),
                chance: condition["chance"].as_f64().unwrap_or(1.0),
                fraction: 1.0, amount: 0.0, once_per_shot: false, victim_proc_type: None,
            });
        }
        if script["Script"] == "/Lotus/Scripts/Mods/RestoreAmmoOnCondition.lua"
            && script["Function"] == "StartMod"
            && event["victimProcType"] == "DT_ELECTRICITY"
            && script["_ammoAmount"] == 1 && script["_restoreFromAmmoPool"] == 1
            && close(num(&condition["chance"]), 0.4) {
            return Some(AmmoRestore {
                kind: "on-hit".into(), chance: 0.4, fraction: 0.0, amount: 1.0,
                once_per_shot: true, victim_proc_type: Some("DT_ELECTRICITY".into()),
            });
        }
    }
    None
}

fn reserve_ammo_refund(branch: &Value) -> bool {
    let path = text(&branch["path"]);
    if path == "/Lotus/Weapons/Thanotech/EntratiWristGun/WristGunIncarnonEvolutions/EntratiWristGunEvoTier2C" {
        return rows(&branch["conditionalEffects"]).iter().any(|condition| {
            let script = &condition["runtimeScripts"]["apply"];
            text(&script["Script"]).rsplit('/').next() == Some("EntratiWristGunIncarnonReplenishAmmoOnKill.lua")
                && script["Function"] == "OnApplyUpgrade" && script["_replenishAmount"] == 10
        });
    }
    if path.contains("/BratonIncarnonEvolutions/") {
        return rows(&branch["conditionalEffects"]).iter().any(|condition| {
            let script = &condition["runtimeScripts"]["apply"];
            script["Script"] == "/Lotus/Scripts/Mods/RestoreAmmoMod.lua"
                && script["Function"] == "OnUpgradeApplied"
                && close(num(&script["_ammoRestorePercent"]), 0.1)
                && condition["nativeEvent"]["kind"] == "on-punchthrough"
                && close(num(&condition["chance"]), 0.2)
        });
    }
    false
}

fn felarx_reload_toggle(branch: &Value) -> bool {
    if branch["path"] != "/Lotus/Upgrades/Evolutions/Shotgun/EvoShotgunShellReloadToggle" {
        return false;
    }
    rows(&branch["conditionalEffects"]).iter().any(|condition| {
        let script = &condition["runtimeScripts"]["apply"];
        script["Script"] == "EvoShotgunShellReloadToggle.lua" && script["Function"] == "ToggleUpgrade"
    })
}

fn stug_fire_multishot(branch: &Value, condition: &Value) -> Option<Vec<Value>> {
    let path = text(&branch["path"]);
    if path != "/Lotus/Weapons/Grineer/Pistols/GrineerCrossbow/StugIncarnonEvolutions/StugEvoTier1A"
        || text(&condition["sourcePath"]) != format!("{path}SubMod")
        || truth(&condition["runtimeScripts"])
        || condition_names(condition) != ["PistolOnShootReloadResetCondition"]
        || condition["maxStacks"] != 10
        || num(&condition["duration"]) != 0.0 {
        return None;
    }
    let terms = rows(&condition["effects"]);
    if terms.iter().any(|e| text(&e["upgradeType"]) == "NONE" && num(&e["valuePerRank"]) != 0.0) { return None; }
    let actual: Vec<Value> = terms.iter().filter(|e| text(&e["upgradeType"]) != "NONE").cloned().collect();
    if actual.len() == 1 && actual[0]["upgradeType"] == "WEAPON_FIRE_ITERATIONS"
        && actual[0]["operation"] == "STACKING_MULTIPLY" && close(num(&actual[0]["valuePerRank"]), 0.05) {
        Some(actual)
    } else { None }
}

fn form_gate_effects(branch: &Value, condition: &Value) -> Option<Vec<Effect>> {
    let path = text(&branch["path"]);
    let source = condition["sourcePath"].as_str().unwrap_or(path);
    let names = condition_names(condition);
    if names == ["OnSybarisIncarnonActivatedCondition"] && source.contains("SybarisEvoTier3ASubMod") {
        let effects: Vec<_> = rows(&condition["effects"]).iter()
            .filter(|e| is_weapon_effect(text(&e["upgradeType"])))
            .map(|e| Effect::export(e, source)).collect();
        return (!effects.is_empty()).then_some(effects);
    }
    if path == "/Lotus/Weapons/Grineer/Pistols/GrineerCrossbow/StugIncarnonEvolutions/StugEvoTier3C"
        && source == format!("{path}SubMod")
        && !truth(&condition["runtimeScripts"])
        && names == ["OnStugIncarnonActivatedCondition"] {
        let terms = rows(&condition["effects"]);
        if terms.iter().any(|e| text(&e["upgradeType"]) == "NONE" && num(&e["valuePerRank"]) != 0.0) { return None; }
        let actual: Vec<_> = terms.iter().filter(|e| text(&e["upgradeType"]) != "NONE").collect();
        if actual.len() == 1 && actual[0]["upgradeType"] == "WEAPON_PROC_CHANCE"
            && actual[0]["operation"] == "ADD_BASE" && close(num(&actual[0]["valuePerRank"]), 0.2) {
            return Some(vec![Effect::export(actual[0], source)]);
        }
    }
    None
}

fn furis_stormburst(branch: &Value, condition: &Value) -> bool {
    let [term] = rows(&condition["effects"]) else { return false; };
    text(&branch["path"]).contains("/FurisIncarnonEvolutions/")
        && condition_names(condition) == ["OnHitwithElecPistolCondition"]
        && term["upgradeType"] == "WEAPON_FIRE_ITERATIONS" && term["operation"] == "ADD"
        && close(num(&term["valuePerRank"]), 0.4) && condition["maxStacks"] == 3 && condition["duration"] == 2
}

fn dual_toxocyst_ability(branch: &Value, condition: &Value) -> bool {
    let [term] = rows(&condition["effects"]) else { return false; };
    text(&branch["path"]).contains("/DualToxocystIncarnonEvolutions/")
        && condition_names(condition) == ["OnWarframeOnlyAbilityCondition"]
        && term["upgradeType"] == "WEAPON_FIRE_ITERATIONS"
        && close(num(&term["valuePerRank"]), 0.05) && condition["maxStacks"] == 20
}

fn zylok_burst_headshot(branch: &Value, condition: &Value) -> bool {
    let [term] = rows(&condition["effects"]) else { return false; };
    text(&branch["path"]).contains("/ZylokIncarnonEvolutions/")
        && condition_names(condition) == ["ZylokOnBurstHeadshot"]
        && term["upgradeType"] == "WEAPON_DAMAGE_AMOUNT" && term["operation"] == "ADD_BASE"
        && close(num(&term["valuePerRank"]), 20.0) && condition["maxStacks"] == 3
}

fn onos_damage_condition(branch: &Value, condition: &Value) -> bool {
    let [term] = rows(&condition["effects"]) else { return false; };
    let names = condition_names(condition);
    text(&branch["path"]).ends_with("/EntratiWristGunEvoTier4B")
        && term["upgradeType"] == "WEAPON_DAMAGE_AMOUNT" && close(num(&term["valuePerRank"]), 2.0)
        && names.len() == 2
        && names.contains(&"EvoTier4BOnPunchthroughCondition")
        && names.contains(&"EvoTier4BOnIncarnonPunchthroughCondition")
}

fn felarx_punchthrough(branch: &Value, condition: &Value) -> bool {
    let [term] = rows(&condition["effects"]) else { return false; };
    branch["path"] == "/Lotus/Upgrades/Evolutions/Shotgun/EvoShotgunAmmoEffOnPunchThrough"
        && condition_names(condition) == ["EvoShotgunOnPunchthroughCondition"]
        && term["upgradeType"] == "WEAPON_AMMO_CONSUME_RATE"
        && close(num(&term["valuePerRank"]), -0.7) && condition["duration"] == 20
}

fn equip_from_primary(condition: &Value) -> Option<f64> {
    let script = &condition["runtimeScripts"]["apply"];
    let terms = rows(&condition["effects"]);
    let duration = condition["duration"].as_f64()?;
    if script["Script"] == "/Lotus/Scripts/Mods/WeaponEquipBuffs.lua" && script["Function"] == "StartMod"
        && script["_previousWeaponSlot"] == "SLOT_2" && (close(duration, 3.0) || close(duration, 4.0))
        && !terms.is_empty() && terms.iter().all(|e| matches!(text(&e["upgradeType"]), "WEAPON_CRIT_CHANCE" | "WEAPON_CRIT_DAMAGE")) {
        Some(duration)
    } else { None }
}

fn require_energy_spent(condition: &Value) -> Option<f64> {
    let script = &condition["runtimeScripts"]["apply"];
    if script["Script"] == "/Lotus/Scripts/Mods/RequireEnergySpent.lua" && script["Function"] == "StartMod" {
        script["_energySpentRequired"].as_f64().filter(|v| v.is_finite() && *v > 0.0)
    } else { None }
}

fn gorgon_refill_growth(condition: &Value) -> bool {
    let script = &condition["runtimeScripts"]["apply"];
    let [term] = rows(&condition["effects"]) else { return false; };
    script["Script"] == "/Lotus/Scripts/Mods/RestoreAmmoOnCondition.lua" && script["Function"] == "StartMod"
        && script["_restoreFromAmmoPool"] == 1
        && term["upgradeType"] == "WEAPON_CLIP_MAX" && term["operation"] == "ADD_BASE"
        && close(num(&term["valuePerRank"]), num(&script["_ammoAmount"]))
        && condition["nativeEvent"]["kind"] == "on-reload-empty-complete"
}

fn soma_shield_utility(branch: &Value, condition: &Value) -> bool {
    let script = &condition["runtimeScripts"]["apply"];
    text(&branch["path"]).contains("/SomaIncarnonEvolutions/")
        && script["Script"] == "/Lotus/Scripts/Mods/ShieldOnCondition.lua" && script["Function"] == "StartMod"
        && script["_shieldAmount"] == 100 && script["_allowOvershields"] == 1
}

fn last_burst_multishot(condition: &Value) -> Option<f64> {
    let script = &condition["runtimeScripts"]["apply"];
    let [term] = rows(&condition["effects"]) else { return None; };
    if script["Script"] == "/Lotus/Scripts/Mods/OnLastBurstCondition.lua"
        && script["Function"] == "StartMod"
        && term["upgradeType"] == "WEAPON_FIRE_ITERATIONS" && term["operation"] == "ADD_BASE" {
        return term["valuePerRank"].as_f64().filter(|value| *value > 0.0);
    }
    None
}

fn shell_reload_fire_rate(condition: &Value) -> bool {
    let path = "/Lotus/Upgrades/Evolutions/Shotgun/EvoShotgunShellReloadFireRate";
    let script = &condition["runtimeScripts"]["apply"];
    let ([event], [term]) = (rows(&condition["conditions"]), rows(&condition["effects"])) else { return false; };
    condition["sourcePath"] == path && event == "EvoShotgunShellReloadCondition"
        && script["Script"] == "EvoShotgunReloadShellFireRate.lua" && script["Function"] == "ApplyUpgrade"
        && condition["maxStacks"] == 99 && condition["duration"] == 1
        && term["upgradeType"] == "WEAPON_FIRE_RATE" && term["operation"] == "STACKING_MULTIPLY"
        && (num(&term["valuePerRank"]) - 0.1).abs() < 1e-8
}

fn onos_consecutive_headshot(branch: &Value, condition: &Value) -> Option<i64> {
    let ([event], [term]) = (rows(&condition["conditions"]), rows(&condition["effects"])) else { return None; };
    let script = &condition["runtimeScripts"]["unapply"];
    if text(&branch["path"]).ends_with("/EntratiWristGunEvoTier4A")
        && event == "EvoTier4AOnConsecutiveHeadshotCondition"
        && condition["maxStacks"] == 4
        && term["upgradeType"] == "WEAPON_HEADSHOT_MULTIPLIER"
        && term["operation"] == "STACKING_MULTIPLY"
        && (num(&term["valuePerRank"]) - 0.3).abs() < 1e-6
        && script["Script"] == "EntratiWristGunIncarnonConsecutiveHeadshots.lua"
        && script["Function"] == "OnUnapplySubUpgrade" {
        return script["_minHeadshotsCount"].as_i64().filter(|value| *value > 0);
    }
    None
}

pub(super) struct Evolution {
    pub choices: Value,
    pub policy: Value,
    pub effects: Vec<Effect>,
    pub form_effects: Vec<Effect>,
    pub notes: Vec<String>,
    pub replay_notes: Vec<String>,
    pub last_multishot: f64,
    pub last_burst_multishot: f64,
    pub puncture_strip: f64,
    pub onos_crit_per_hit: f64,
    pub field_duration: Option<f64>,
    pub refill_growth: bool,
    pub ammo_restore: Option<AmmoRestore>,
    pub miter_charge_aoe: Option<(f64, f64, f64)>,
    pub sources: Vec<Trigger>,
}

#[derive(Clone)]
pub(super) struct Trigger {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub replay: wfcore_lib::replay::SourceInput,
    pub condition_text: String,
    pub victim_proc_type: Option<String>,
    pub effects: Vec<Effect>,
    pub cap: f64,
    pub duration: f64,
    pub chance: f64,
    pub fixed: bool,
    pub hold: bool,
}

pub(super) fn condition_kind(value: &Value) -> Option<&str> {
    if let Some(kind) = value["nativeEvent"]["kind"].as_str().or_else(|| value["eventKind"].as_str()) { return Some(kind); }
    let keys = rows(&value["conditions"]);
    let tag = &value["conditionTag"];
    let candidates = if keys.is_empty() { std::slice::from_ref(tag) } else { keys };
    candidates.iter().find_map(|key| {
        let key = text(key).rsplit('/').next().unwrap_or_default().to_ascii_lowercase();
        match key.as_str() {
            "onreloadfromemptyclipcondition" | "onreloadfromemptycondition_description" => Some("on-reload-empty"),
            "onreloadarchgunfromemptyclipcondition" => Some("on-reload-empty-complete"),
            "onreloadshotguncondition" | "onreloadriflecondition" | "onreloadpistolcondition" => Some("on-reload-complete"),
            "onreloadcondition" => Some("on-reload"),
            "burstononbursthit" | "rifleonfullbursthit" => Some("on-burst-hit"),
            "onweakpointhitcondition" | "onheadshotcondition" | "onheadshotriflecondition" | "onheadshotpistolcondition"
            | "onheadshotpistolnoabilityweaponscondition" | "evopistolonheadshotcondition" | "evopistolonheadshotconditionb"
            | "evorifleontwoheadshotscondition" => Some("on-headshot"),
            "onpistolheadshotkillcondition" | "onpistolheadshotkillnojetpistolcondition" | "onheadshotkillanysourcecondition"
            | "onheadshotkillcondition" | "onkillheadshotriflecondition" => Some("on-headshot-kill"),
            "onkillcondition" | "onkillriflecondition" | "onpistolkillcondition" | "onshotgunkillcondition" => Some("on-kill"),
            "onprimarykillcondition" => Some("on-primary-kill"),
            "onmeleekillanysourcecondition" | "onmeleekillcondition" => Some("on-melee-kill"),
            "oncritcondition" | "oncriticalhitcondition" => Some("on-crit"),
            "onhitcondition" => Some("on-hit"),
            "onheatproccondition" => Some("proc-DT_FIRE"),
            "oncoldproccondition" => Some("proc-DT_FREEZE"),
            "ontoxinproccondition" => Some("proc-DT_POISON"),
            "onelectricityproccondition" => Some("proc-DT_ELECTRICITY"),
            "onproccondition" | "onstatusprocallcondition" => Some("on-proc"),
            "evopistolonnocritorproccondition" => Some("on-noncrit-no-proc"),
            "onshotgunclosekillcondition" => Some("on-close-kill"),
            "evoonshieldbreakcondition" => Some("on-self-shield-broken"),
            "onoverguardbrokencondition" => Some("on-self-overguard-broken"),
            "onglaiveconsecutivethrow" => Some("on-glaive-throw"),
            _ => None,
        }
    })
}

fn passive_condition(condition: &Value) -> bool {
    condition["applyUpgradesByDefault"] == 1 || condition["applyUpgradesByDefault"] == true ||
        (rows(&condition["conditions"]) == [json!("/Lotus/Upgrades/CosmeticEnhancers/Defensive/OnShieldDamageCondition")]
            && !truth(&condition["conditionTag"]) && !truth(&condition["runtimeScripts"]))
}

impl Evolution {
    pub fn resolve(data: &EngineData, req: &Request<'_>) -> SimResult<Self> {
        Self::resolve_initial(data, req, false)
    }

    pub fn resolve_initial(data: &EngineData, req: &Request<'_>, auto_search: bool) -> SimResult<Self> {
        let mut result = Self {
            choices: json!({}), policy: json!({}), effects: Vec::new(), form_effects: Vec::new(),
            notes: Vec::new(), replay_notes: Vec::new(),
            last_multishot: 0.0, last_burst_multishot: 0.0, puncture_strip: 0.0, onos_crit_per_hit: 0.0,
            field_duration: None, refill_growth: false, ammo_restore: None, miter_charge_aoe: None,
            sources: Vec::new(),
        };
        let incarnon = &req.weapon["incarnon"];
        let tiers = rows(&incarnon["tiers"]);
        let mut explicit = std::collections::BTreeMap::new();
        if let Some(requested) = req.choices.as_object() {
            for (key, value) in requested {
                let Some(tier) = key.trim().strip_prefix("tier").unwrap_or(key).parse::<u64>().ok() else { continue; };
                let want = if let Some(v) = value.as_str() { v.trim().to_owned() } else { value.to_string() };
                if want.is_empty() { continue; }
                if explicit.insert(tier, want).is_some() { return Err(format!("重复的灵化阶段 tier{tier}")); }
                if !tiers.iter().any(|row| row["tier"] == tier && (2..=5).contains(&tier)
                    && (row["selectable"] == true || rows(&row["branches"]).len() > 1)) {
                    return Err(format!("此武器无法选择灵化阶段 tier{tier}"));
                }
            }
        }
        if tiers.is_empty() { return Ok(result); }
        let defaults = &data.incarnon_defaults;
        let adapter = text(&incarnon["adapter"]);
        let key = adapter.trim_end_matches('/').rsplit('/').next().unwrap_or_default();
        result.policy = json!({"adapter": adapter, "strategyKey": key, "sampledAt": defaults["sampledAt"],
            "gameBuild": defaults["gameBuild"], "matched": false});
        let mut policy_route = &Value::Null;
        if defaults["gameBuild"] != BUILD_LABEL {
            result.policy["reason"] = json!("build-mismatch");
            result.notes.push("incarnon-policy-build-mismatch".into());
        } else if key.is_empty() {
            result.policy["reason"] = json!("weapon-adapter-missing");
            result.notes.push("incarnon-policy-adapter-missing".into());
        } else if let Some((name, strategy)) = defaults["strategies"].as_object().and_then(|v|
            v.iter().find(|(name, strategy)| name.eq_ignore_ascii_case(key) && strategy.is_object())) {
            policy_route = &strategy["route"];
            let builds = rows(&strategy["builds"]);
            let sources = if rows(&strategy["sources"]).is_empty() {
                let base = text(&defaults["sourceBase"]).trim_end_matches('/');
                let mut sources: Vec<_> = builds.iter().filter(|b| !b["id"].is_null())
                    .map(|b| format!("{base}/{}/", b["id"])).collect();
                if truth(&defaults["regionalSource"]) { sources.push(text(&defaults["regionalSource"]).into()); }
                json!(sources)
            } else { strategy["sources"].clone() };
            result.policy.as_object_mut().unwrap().extend(json!({
                "strategyKey": name, "objective": strategy["objective"], "confidence": strategy["confidence"],
                "sources": sources, "builds": builds, "alternatives": rows(&strategy["alternatives"]),
                "sourceKind": defaults["sourceKind"].as_str().unwrap_or("whole-build-votes"),
                "selectionMode": "community-default", "matched": true
            }).as_object().unwrap().clone());
        } else {
            result.policy["reason"] = json!("strategy-not-found");
            result.notes.push(format!("incarnon-policy-{key}-not-found"));
        }
        let mut applied = Vec::new();
        for tier in tiers {
            let number = tier["tier"].as_u64().unwrap_or(0);
            let branches = rows(&tier["branches"]);
            if number == 1 {
                for branch in branches {
                    result.add_actor_effects(branch, &req.scenario, req.weapon);
                }
                continue;
            }
            if number < 2 || branches.is_empty() { continue; }
            let tier_key = format!("tier{number}");
            let policy_id = policy_route[&tier_key].as_str().or_else(|| policy_route[number.to_string()].as_str());
            let requested = explicit.get(&number).map(String::as_str);
            let wanted = requested.or(policy_id);
            let picked = wanted.and_then(|id| branches.iter().enumerate().find_map(|(index, b)| {
                (b["id"] == id || b["path"] == id
                    || id.parse::<u64>().ok() == Some(b["index"].as_u64().unwrap_or(index as u64 + 1)))
                    .then_some(b)
            }));
            if requested.is_some() && picked.is_none() {
                return Err(format!("灵化阶段 {tier_key} 没有选项 {}", requested.unwrap()));
            }
            let branch = if let Some(branch) = picked { branch } else if branches.len() == 1 || auto_search { &branches[0] } else {
                return Err(format!("灵化阶段 {tier_key} 需要指定可用的进化选项"));
            };
            let id = text(&branch["id"]);
            if requested.is_none() && policy_id == Some(id) { applied.push(tier_key.clone()); }
            result.choices[&tier_key] = json!(id);
            result.add_branch(branch, req,
                &data.mechanics["infinite-conditions"]["sources"]);
        }
        result.policy["appliedTiers"] = json!(applied);
        result.notes.sort_unstable();
        result.notes.dedup();
        Ok(result)
    }

    fn add_actor_effects(&mut self, branch: &Value, scenario: &Scenario<'_>, weapon: &Value) {
        for condition in rows(&branch["conditionalEffects"]) {
            if let Some(stacks) = actor_gate(condition, scenario, weapon).filter(|s| *s > 0.0) {
                let path = condition["sourcePath"].as_str().unwrap_or(text(&branch["path"]));
                self.effects.extend(rows(&condition["effects"]).iter()
                    .filter(|v| is_weapon_effect(text(&v["upgradeType"])))
                    .map(|v| {
                        let mut effect = Effect::export(v, path);
                        effect.value *= stacks;
                        effect
                    }));
            }
        }
    }

    fn add_branch(&mut self, branch: &Value, req: &Request<'_>, infinite_sources: &Value) {
        let scenario = &req.scenario;
        let path = text(&branch["path"]);
        let id = text(&branch["id"]);
        let conditions = rows(&branch["conditionalEffects"]);
        // Audited Puncture-triggered strip is consumed by replay, with no
        // unconditional panel contribution from its flattened child row.
        if path.contains("/LatronIncarnonEvolutions/") && conditions.iter().any(|condition| {
            let script = &condition["runtimeScripts"]["apply"];
            script["Script"] == "/Lotus/Upgrades/Boons/Offensive/ReduceArmor.lua"
                && script["Function"] == "ReduceArmor"
                && (num(&script["_armorReduction"]) - 0.2).abs() < 1e-5
                && script["_operationType"] == "STACKING_MULTIPLY"
                && condition_kind(condition) == Some("proc-DT_PUNCTURE")
        }) {
            self.puncture_strip = 0.2;
            return;
        }
        if path.ends_with("/EntratiWristGunEvoTier4C") && conditions.iter().any(|condition| {
            let script = &condition["runtimeScripts"]["apply"];
            script["Script"] == "EntratiWristGunIncarnonCritsForHits.lua"
                && script["Function"] == "OnApplySubUpgrade"
                && (num(&script["_critValuePerTarget"]) - 0.05).abs() < 1e-6
                && script["_maxStacks"] == 50
        }) {
            self.onos_crit_per_hit = 0.05;
            return;
        }
        if let Some(effect) = incarnon_stat_conversion(branch) {
            self.effects.push(effect);
            return;
        }
        if let Some(multiplier) = torid_field_duration(branch) {
            self.field_duration = Some(multiplier);
            return;
        }
        if let Some(spec) = miter_charge_aoe(branch) {
            self.miter_charge_aoe = Some(spec);
            return;
        }
        if let Some(restore) = ammo_restore_configuration(branch) {
            self.ammo_restore = Some(restore);
            return;
        }
        if reserve_ammo_refund(branch) {
            return;
        }
        if felarx_reload_toggle(branch) {
            let cond = json!({
                "sourcePath": path,
                "toggleOn": "on-reload-complete",
                "maxStacks": 1,
                "duration": 0,
                "chance": 1.0,
                "conditionText": "完整装填后在 +4 米穿透和 +100% 投射物速度之间切换；投射物速度作用于衰减距离，穿透不增加单目标伤害。",
            });
            let term = Effect::export(&json!({
                "upgradeType": "WEAPON_PROJECTILE_SPEED",
                "operation": "STACKING_MULTIPLY",
                "valuePerRank": 1.0,
            }), path);
            self.sources.push(super::events::source(branch, &cond, 0, "on-reload-toggle",
                vec![term], None, req, None, infinite_sources));
            return;
        }
        let mut unknown_conditions = false;
        let known_condition = |condition: &Value| {
            actor_gate(condition, scenario, req.weapon).is_some()
                || last_burst_multishot(condition).is_some()
                || shell_reload_fire_rate(condition)
                || onos_consecutive_headshot(branch, condition).is_some()
                || stug_fire_multishot(branch, condition).is_some()
                || form_gate_effects(branch, condition).is_some()
                || furis_stormburst(branch, condition)
                || dual_toxocyst_ability(branch, condition)
                || zylok_burst_headshot(branch, condition)
                || onos_damage_condition(branch, condition)
                || felarx_punchthrough(branch, condition)
                || equip_from_primary(condition).is_some()
                || require_energy_spent(condition).is_some()
                || gorgon_refill_growth(condition)
                || soma_shield_utility(branch, condition)
        };
        let runtime_handled = conditions.iter().any(known_condition);
        for (index, condition) in conditions.iter().enumerate() {
            if let Some(value) = last_burst_multishot(condition) {
                self.last_burst_multishot += value;
                continue;
            }
            let source = condition["sourcePath"].as_str().unwrap_or(path);
            let effects = rows(&condition["effects"]);
            if shell_reload_fire_rate(condition) {
                // 引擎导出的 1 秒不是持续时间。层数由下一次换弹或收枪清空。
                let mut shell_event = condition.clone();
                shell_event["duration"] = json!(0);
                shell_event["resetOn"] = json!(["on-reload", "on-holster"]);
                self.sources.push(super::events::source(branch, &shell_event, index, "on-shell-reloaded",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if let Some(minimum) = onos_consecutive_headshot(branch, condition) {
                let mut headshot_event = condition.clone();
                headshot_event["minimumConsecutive"] = json!(minimum);
                headshot_event["conditionText"] = json!("连续爆头达到 2 次后，每次增加 +30% 爆头伤害，最多 4 层；身体命中会清空。");
                self.sources.push(super::events::source(branch, &headshot_event, index, "on-consecutive-headshot",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if let Some(actual) = stug_fire_multishot(branch, condition) {
                let mut event = condition.clone();
                event["resetOn"] = json!(["on-reload", "on-transform"]);
                event["conditionText"] = json!("每次开火增加一层；换弹、进入或退出灵化形态时清空。每层 +5% 多重射击，最多 10 层。");
                self.sources.push(super::events::source(branch, &event, index, "on-fire",
                    super::loadout::terms(&Value::Array(actual), source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if let Some(gated) = form_gate_effects(branch, condition) {
                self.form_effects.extend(gated);
                continue;
            }
            if furis_stormburst(branch, condition) {
                let mut event = condition.clone();
                event["stackMode"] = json!("per-stack");
                event["nativeEvent"] = json!({"kind": "on-hit", "victimProcType": "DT_ELECTRICITY", "requiredCount": 1});
                event["conditionText"] = json!("命中已经带有电击异常的目标后，额外 +0.4 多重射击，最多 3 层；每层独立持续 2 秒。");
                self.sources.push(super::events::source(branch, &event, index, "on-hit",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if dual_toxocyst_ability(branch, condition) {
                let mut event = condition.clone();
                event["initialStateKey"] = json!("abilityUses");
                event["conditionText"] = json!("玩家施放战甲技能后增加一层多重射击，每层 +5%，最多 20 层；从显式战斗状态读取已施法次数和后续施法时点。");
                self.sources.push(super::events::source(branch, &event, index, "on-warframe-ability",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if zylok_burst_headshot(branch, condition) {
                let mut event = condition.clone();
                event["resetOn"] = json!(["on-reload", "on-transform"]);
                event["conditionText"] = json!("基础形态一次按下和松开扳机的两发都爆头后，增加 +20 基础伤害，最多 3 层；换弹、进入或退出灵化形态时清空。");
                self.sources.push(super::events::source(branch, &event, index, "on-burst-headshot",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if onos_damage_condition(branch, condition) {
                let mut event = condition.clone();
                event["conditionText"] = json!("基础形态穿透命中后续敌人，或灵化爆发攻击累计命中 2 次后：+200% 武器伤害，持续 10 秒。");
                self.sources.push(super::events::source(branch, &event, index, "on-onos-damage-condition",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if felarx_punchthrough(branch, condition) {
                let mut event = condition.clone();
                event["conditionText"] = json!("同一个弹丸穿透并命中 3 名不同敌人后，弹药消耗减少 70%，持续 20 秒；后续目标数需显式设置为至少 2。");
                self.sources.push(super::events::source(branch, &event, index, "on-three-enemy-punchthrough",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if let Some(duration) = equip_from_primary(condition) {
                let mut event = condition.clone();
                event["runtimeScripts"] = json!({});
                event["resetOn"] = json!(["on-holster"]);
                event["conditionText"] = json!(format!("从主武器切换至当前武器后，获得暴击基数加成，持续 {duration} 秒。"));
                self.sources.push(super::events::source(branch, &event, index, "on-equip-from-primary",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if let Some(required) = require_energy_spent(condition) {
                let mut event = condition.clone();
                event["runtimeScripts"] = json!({});
                event["energyGate"] = json!(required);
                self.sources.push(super::events::source(branch, &event, index, "on-energy-spent",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if gorgon_refill_growth(condition) {
                self.refill_growth = true;
                let mut event = condition.clone();
                event["runtimeScripts"] = json!({});
                self.sources.push(super::events::source(branch, &event, index, "on-reload-empty-complete",
                    super::loadout::terms(&condition["effects"], source, 0, 1.0), None, req, None, infinite_sources));
                continue;
            }
            if soma_shield_utility(branch, condition) {
                continue;
            }
            if let Some(stacks) = actor_gate(condition, scenario, req.weapon) {
                if stacks > 0.0 {
                    for (child_idx, child) in rows(&condition["runtimeExtraMods"]).iter().enumerate() {
                        if condition_names(child) == ["DreadOnConsecutiveHit"]
                            && child["maxStacks"] == 5 && truth(&child["nativeInfinite"]) {
                            let child_source = child["sourcePath"].as_str().unwrap_or(source);
                            let mut event = child.clone();
                            event["runtimeScripts"] = json!({});
                            event["duration"] = json!(0);
                            event["hold"] = json!(true);
                            event["resetOn"] = json!(["on-miss"]);
                            event["conditionText"] = json!("装备绝望和憎恨时，每次命中增加 +10 基础伤害与 +10% 射速，最多 5 层；整次射击未命中时清空。");
                            self.sources.push(super::events::source(branch, &event, index + child_idx + 1, "on-hit",
                                super::loadout::terms(&child["effects"], child_source, 0, 1.0), None, req, None, infinite_sources));
                        }
                    }
                }
                continue;
            }
            if passive_condition(condition) || known_condition(condition)
                || (!truth(&condition["conditions"]) && !truth(&condition["runtimeScripts"]) && !truth(&condition["conditionTag"]))
                || effects.iter().any(|row| row["upgradeType"] == "WEAPON_LAST_MULTISHOT") {
                continue;
            }
            let actual_effects: Vec<Value> = effects.iter().filter(|v| !is_placeholder_none(v)).cloned().collect();
            if let Some(kind) = condition_kind(condition).filter(|_| {
                !truth(&condition["runtimeScripts"]) && !actual_effects.is_empty() &&
                    actual_effects.iter().all(|v| is_weapon_effect(text(&v["upgradeType"])))
            }) {
                self.sources.push(super::events::source(branch, condition, index, kind,
                    super::loadout::terms(&Value::Array(actual_effects), source, 0, 1.0), None, req, None, infinite_sources));
            } else if !actual_effects.is_empty() {
                unknown_conditions = true;
                if !truth(&condition["runtimeScripts"]) && (truth(&condition["conditions"]) || truth(&condition["conditionTag"])) {
                    self.replay_notes.push(format!("{source}:event-condition-unmodeled"));
                }
            }
        }
        for raw in rows(&branch["effects"]) {
            let effect = Effect::export(raw, path);
            if effect.upgrade == "WEAPON_LAST_MULTISHOT" {
                self.last_multishot += effect.value;
                continue;
            }
            let conditional = conditions.iter().find(|c| truth(&c["effects"]) &&
                c["sourcePath"].as_str().unwrap_or(path) == raw["sourcePath"].as_str().unwrap_or(path));
            if let Some(condition) = conditional {
                if known_condition(condition) { continue; }
                if passive_condition(condition) || (!truth(&condition["conditions"]) && !truth(&condition["runtimeScripts"])) {
                    if is_weapon_effect(&effect.upgrade) { self.effects.push(effect); }
                } else if is_placeholder_none(raw) && condition_kind(condition).is_some() && !truth(&condition["runtimeScripts"]) {
                    continue;
                } else if condition_kind(condition).is_none() || truth(&condition["runtimeScripts"]) {
                    self.notes.push(format!("incarnon-{id}-conditional-source-excluded"));
                }
            } else if is_weapon_effect(&effect.upgrade) {
                self.effects.push(effect);
            } else if !(runtime_handled && effect.upgrade == "NONE") {
                self.notes.push(format!("incarnon-{id}-{}-not-evaluated", effect.upgrade));
            }
        }
        if unknown_conditions { self.notes.push(format!("incarnon-{id}-conditional-effects-not-applied")); }
        if truth(&branch["runtimeScripts"]) && !runtime_handled {
            self.notes.push(format!("incarnon-{id}-runtime-scripts-not-applied"));
        }
        self.add_actor_effects(branch, scenario, req.weapon);
        if truth(&branch["unresolvedReferences"]) { self.notes.push(format!("incarnon-{id}-unresolved-references")); }
    }
}

pub(super) fn is_weapon_effect(upgrade: &str) -> bool {
    mods::supports_effect(upgrade) || matches!(upgrade, super::mod_runtime::CONSECUTIVE_DAMAGE | crate::data::MQ_AUGMENT_EFFECT)
}

#[derive(Default)]
pub(in crate::simulate) struct ModeCache {
    profile: OnceLock<Value>,
    panel: OnceLock<Result<ModsPrep, String>>,
    attack: OnceLock<Result<ModsPrep, String>>,
    innate: OnceLock<Vec<Effect>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum ReplayPart { Heavy(usize), Radial(usize), Slam, SlamWave, GlaiveDirect, GlaiveBounce, GlaiveRecall, Field, Terminal, MiterChargeAoe, StugEmbed, StugExplosion, StugChild,
    OrbMerge, OrbExplosion, Singularity, DiscImpact, DiscBlast, DiscAura }

#[derive(Clone)]
pub(super) struct Weapon<'a> {
    pub data: &'a EngineData,
    pub req: &'a Request<'a>,
    pub path: &'a str,
    pub modes: &'a [Value],
    pub reference: &'a Value,
    pub incarnon: &'a Value,
    pub innate: &'a [Value],
    passive: &'a Value,
    pub(in crate::simulate) cache: Arc<[ModeCache]>,
    parts: rc::Rc<RefCell<FxHashMap<(usize, ReplayPart), rc::Rc<ModsPrep>>>>,
}

fn numeric(value: &Value, default: Num) -> Num {
    if let Some(v) = value.as_i64() { Num::I(v) }
    else if let Some(v) = value.as_f64() { Num::F(v) }
    else { default }
}

pub(super) fn nonzero(value: &Value, default: f64) -> f64 {
    value.as_f64().filter(|v| *v != 0.0).unwrap_or(default)
}

impl<'a> Weapon<'a> {
    pub fn new(data: &'a EngineData, req: &'a Request<'a>) -> Self {
        let cache = (0..rows(&req.weapon["fireModes"]).len()).map(|_| ModeCache::default()).collect();
        Self::with_cache(data, req, cache)
    }

    pub(in crate::simulate) fn with_cache(data: &'a EngineData, req: &'a Request<'a>, cache: Arc<[ModeCache]>) -> Self {
        let path = text(&req.weapon["path"]);
        let reference = data.mechanics.get("combat-reference").unwrap_or(&Value::Null);
        let modes = rows(&req.weapon["fireModes"]);
        let passive = &data.mechanics.get("weapon-passives").unwrap_or(&Value::Null)["weapons"][path];
        Self { data, req, path, modes, reference, incarnon: &reference["incarnon"][path],
            passive, innate: rows(&passive["innate"]),
            cache, parts: Default::default() }
    }

    pub fn is_incarnon(&self, index: usize) -> bool {
        truth(&self.req.weapon["isIncarnon"]) && self.modes[index]["isIncarnonForm"].as_bool()
            .unwrap_or(index > 0 && index + 1 == self.modes.len())
    }

    /// Search variants may change aim, window or evolution choices while keeping
    /// the exported weapon and panel scenario from the original request.
    pub fn with_request<'b>(&'b self, req: &'b Request<'b>) -> Weapon<'b> {
        debug_assert!(std::ptr::eq(req.weapon, self.req.weapon));
        Weapon { req, ..self.clone() }
    }

    pub fn profile(&self, index: usize) -> &Value {
        self.cache[index].profile.get_or_init(|| self.prepare_profile(index))
    }

    fn prepare_profile(&self, index: usize) -> Value {
        let mode = &self.modes[index];
        let root = &self.reference["auditedAttacks"][self.path];
        let selected = if index == 0 { root } else { &root["modes"][index.to_string()] };
        let mut profile = if self.is_incarnon(index) && !truth(&selected["allowIncarnon"]) {
            json!({})
        } else { selected.as_object().map_or_else(|| json!({}), |m| Value::Object(m.clone())) };
        if index == 0 {
            if let Some(spool) = self.data.rules.fire_rate_spool[self.path].as_object() {
                profile.as_object_mut().unwrap().extend(spool.clone());
            }
        }
        let cadence = &self.reference["cadenceProfiles"][self.path];
        if cadence["fireMode"] == index {
            profile.as_object_mut().unwrap().extend(cadence.as_object().unwrap().clone());
        }
        let total = psum(named(&mode["damage"]["types"]).into_iter().map(|(_, v)| v));
        if profile["ammoCost"].as_f64().is_some_and(|v| v != num(&mode["ammoCost"]))
            || (truth(&profile["projectile"]) && profile["projectile"] != mode["damage"]["projectile"])
            || profile["directTotal"].as_f64().is_some_and(|v| (v - total).abs() > 0.02) {
            profile = json!({});
        }
        let charge = self.mode_profile("charge-profiles", index);
        if !charge.is_null() && !truth(&profile["bow"]) {
            if !profile["charge"].is_object() {
                profile["charge"] = json!({"seconds": charge["seconds"], "beforeFire": charge["beforeFire"]});
            }
            profile["charge"]["scalesWithFireRate"] = json!(charge["chargeModifier"] == "WEAPON_FIRE_RATE");
        }
        if !self.is_incarnon(index) {
            let battery = self.mechanics("battery-profiles");
            if !battery.is_null() {
                profile["battery"] = battery.clone();
                if self.path == "/Lotus/Weapons/Sentients/Shedu/SheduHeavyWeapon" {
                    // WFSim Shedu battery: empty and partial waits are distinct.
                    profile["battery"]["delayEmptySeconds"] = json!(1.0);
                }
            }
            if profile["reloadPerShell"].is_null() {
                if let Some(shell) = self.mechanics("shell-reload-profiles").as_object() {
                    profile.as_object_mut().unwrap().extend(shell.clone());
                }
            }
        }
        profile
    }

    pub fn mechanics(&self, dataset: &str) -> &Value {
        &self.data.mechanics.get(dataset).unwrap_or(&Value::Null)["weapons"][self.path]
    }

    pub fn mode_profile(&self, dataset: &str, index: usize) -> &Value {
        let imported = &self.mechanics(dataset)["modes"][index.to_string()];
        let mode = &self.modes[index];
        if imported["trigger"] == mode["trigger"] &&
            imported["behaviour"].as_u64().is_none_or(|v| mode["index"] == v) &&
            (num(&imported["fireRate"]) - num(&mode["fireRate"])).abs() <= 1e-6 {
            imported
        } else { &Value::Null }
    }

    pub(super) fn innate_effects(&self, index: usize) -> &[Effect] {
        self.cache[index].innate.get_or_init(|| {
            let mut out: Vec<Effect> = self.innate.iter().filter(|source| {
                !truth(&source["fireModes"]) || rows(&source["fireModes"]).iter().any(|v| v == index)
            }).flat_map(|source| rows(&source["effects"]).iter()
                .filter(|effect| is_weapon_effect(text(&effect["upgradeType"]))
                    && (source["perfectReloadRange"].is_null() || self.req.scenario.perfect_reload
                        || effect["upgradeType"] != "WEAPON_RELOAD_TIME"))
                .map(|effect| Effect::export(effect, text(&source["path"]))))
                .collect();
            if let Some(sniper) = self.data.mechanics.get("sniper-mechanics")
                .and_then(|m| m["weapons"].get(self.path))
                .filter(|v| v.is_object())
            {
                let zoom = &sniper["zoom"];
                let behaviors = rows(&sniper["combo"]["behaviors"]);
                let mode_ok = behaviors.is_empty() || behaviors.iter().any(|v| v == index);
                if mode_ok && (!truth(&zoom["aimGated"]) || self.req.scenario.aiming) {
                    for raw in rows(&zoom["effects"]) {
                        if !is_weapon_effect(text(&raw["upgradeType"])) {
                            continue;
                        }
                        let mut adapted = raw.clone();
                        if adapted.get("valuePerRank").is_none() {
                            if let Some(v) = raw.get("value") {
                                adapted["valuePerRank"] = v.clone();
                            }
                        }
                        out.push(Effect::export(&adapted, "sniper-mechanics:zoom"));
                    }
                }
            }
            out
        })
    }

    fn co_payload(&self, index: usize, effects: &[Effect], fields: &ModdedFields) -> Value {
        let innate = self.innate_effects(index);
        json!(fields.co_bucket.iter().map(|&pos| {
            effects.get(pos).unwrap_or_else(|| &innate[pos - effects.len()]).payload()
        }).collect::<Vec<_>>())
    }

    pub fn uses_status_count(&self, effects: &[Effect]) -> bool {
        let index = if self.req.scenario.heavy && !rows(&self.req.weapon["heavyAttack"]["components"]).is_empty() {
            0
        } else { self.req.mode };
        effects.iter().chain(self.innate_effects(index)).any(|effect| matches!(effect.upgrade.as_str(),
            "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE" | "WEAPON_CRIT_CHANCE_IF_VICTIM_PROC_ACTIVE"
            | "WEAPON_CRIT_UNDER_PROC_THRESHOLD_MAX"))
    }

    pub fn panel_fields(&self, effects: &[Effect], status_count: f64, skipped: &[String]) -> SimResult<(ModdedFields, Value)> {
        self.panel(effects, status_count, skipped, true)
    }

    pub fn panel_for_score(&self, effects: &[Effect], status_count: f64, skipped: &[String], heavy_metadata: bool)
        -> SimResult<(ModdedFields, Value)> {
        self.panel(effects, status_count, skipped, heavy_metadata)
    }

    fn panel(&self, effects: &[Effect], status_count: f64, skipped: &[String], metadata: bool) -> SimResult<(ModdedFields, Value)> {
        let components = rows(&self.req.weapon["heavyAttack"]["components"]);
        if !self.req.scenario.heavy || components.is_empty() {
            return self.reduce_mode(self.req.mode, effects, self.req.scenario.cycle,
                status_count, self.req.scenario.heavy, skipped).map(|fields| {
                    let wire = if metadata { json!({"co_bucket": self.co_payload(self.req.mode, effects, &fields)}) }
                        else { Value::Null };
                    (fields, wire)
                });
        }
        let mut first = None;
        let mut types = indexmap::IndexMap::new();
        let mut payload = Vec::new();
        let mut total = 0.0;
        let mut unsupported = std::collections::BTreeSet::new();
        let mut all_skipped = Vec::new();
        for (index, component) in components.iter().enumerate() {
            if !truth(&component["damage"]["types"]) { continue; }
            let count = component.get("count").map_or(Some(1.0), Value::as_f64);
            let Some(count) = count.filter(|n| *n > 0.0) else { continue; };
            let prep = self.cached_part(0, ReplayPart::Heavy(index), || {
                let mut damage = component["damage"].clone();
                damage.as_object_mut().unwrap().remove("components");
                damage.as_object_mut().unwrap().remove("radial");
                let mut mode = json!({"multishot": count, "fireRate": 0.0, "reloadTime": 0.0});
                mode["damage"] = damage;
                self.prepare(0, &mode, &Value::Null, false, false)
            })?;
            let fields = self.reduce_prepared(0, &prep, effects, status_count, true, skipped);
            let count = fields.multishot;
            if metadata {
                let vector: serde_json::Map<_, _> = fields.damage_types.0.iter().map(|&(id, value)| {
                    let amount = value * count;
                    *types.entry(id).or_insert(0.0) += amount;
                    (mods::name(id), json!(amount))
                }).collect();
                let sum = psum(vector.values().map(num));
                let average = psum(fields.damage_types.0.iter().map(|v| v.1)) * tables::effective_hit_multiplier(
                    fields.crit_chance.f(), fields.crit_multiplier, fields.noncrit_damage_multiplier, 1.0, fields.double_crit_chance)
                    * fields.falloff_multiplier;
                let expected = average * count;
                total += expected;
                let shares: serde_json::Map<_, _> = vector.iter().filter(|_| sum != 0.0)
                    .map(|(name, v)| (name.clone(), json!(num(v) / sum))).collect();
                let mut part = json!({"id": component["id"], "kind": component["kind"], "source": component["source"],
                    "count": count, "damage": {"total": sum, "types": vector, "shares": shares,
                        "critChance": fields.crit_chance.f(), "critMultiplier": fields.crit_multiplier,
                        "doubleCritChance": fields.double_crit_chance, "procChance": fields.status_chance},
                    "expectedDamage": expected});
                for key in ["forcedProcs", "radius", "falloff", "recallMultiplier"] {
                    if !component[key].is_null() { part[key] = component[key].clone(); }
                }
                payload.push(part);
            } else {
                for &(id, value) in &fields.damage_types.0 {
                    *types.entry(id).or_insert(0.0) += value * count;
                }
            }
            unsupported.extend(fields.unsupported.iter().cloned());
            for note in &fields.skipped {
                if !all_skipped.contains(note) { all_skipped.push(note.clone()); }
            }
            if first.is_none() { first = Some(fields); }
        }
        let mut fields = first.ok_or("重击缺少伤害数据")?;
        fields.damage_types.0 = types.into_iter().collect();
        fields.multishot = 1.0;
        fields.fire_rate = Num::F(0.0);
        fields.magazine = 0.0;
        fields.reload_time = Num::F(0.0);
        fields.falloff_multiplier = 1.0;
        fields.unsupported = unsupported.into_iter().collect();
        fields.skipped = all_skipped;
        let wire = if metadata {
            json!({"heavy_damage": total, "heavy_components": payload, "co_bucket": self.co_payload(0, effects, &fields)})
        } else { Value::Null };
        Ok((fields, wire))
    }

    pub fn reduce_mode(&self, index: usize, effects: &[Effect], cycle: bool, status_count: f64,
        heavy: bool, skipped: &[String]) -> SimResult<ModdedFields> {
        let cache = &self.cache[index];
        let prep = if cycle { &cache.panel } else { &cache.attack };
        let prep = prep.get_or_init(|| self.prepare(index, &self.modes[index], self.profile(index), cycle, false))
            .as_ref().map_err(Clone::clone)?;
        Ok(self.reduce_prepared(index, prep, effects, status_count, heavy, skipped))
    }

    pub fn charged_volley(&self, index: usize, rounds: u64, effects: &[Effect], status_count: f64)
        -> SimResult<ModdedFields> {
        let profile = self.profile(index);
        let mut prep = self.prepare(index, &self.modes[index], profile, false, false)?;
        // Loading extra rounds changes the firing iterations only. The original
        // pellet count still normalizes flat damage and status chance.
        prep.charged_fire_iterations = Some(rounds as f64 * num(&profile["chargeVolley"]["rawFireIterations"]));
        Ok(self.reduce_prepared(index, &prep, effects, status_count, false, &[]))
    }

    pub fn prepare_replay_part(&self, index: usize, part: ReplayPart,
        prepare_mode: impl FnOnce() -> Value) -> SimResult<rc::Rc<ModsPrep>> {
        self.cached_part(index, part, || self.prepare(index, &prepare_mode(), self.profile(index), false, true))
    }

    fn cached_part(&self, index: usize, part: ReplayPart,
        prepare: impl FnOnce() -> SimResult<ModsPrep>) -> SimResult<rc::Rc<ModsPrep>> {
        let mut parts = self.parts.borrow_mut();
        let part = (index, part);
        if let Some(prep) = parts.get(&part) { return Ok(rc::Rc::clone(prep)); }
        let prep = rc::Rc::new(prepare()?);
        parts.insert(part, rc::Rc::clone(&prep));
        Ok(prep)
    }

    pub fn reduce(&self, index: usize, mode: &Value, profile: &Value, effects: &[Effect],
                  cycle: bool, status_count: f64, part: bool, heavy: bool, skipped: &[String]) -> SimResult<ModdedFields> {
        let prep = self.prepare(index, mode, profile, cycle, part)?;
        Ok(self.reduce_prepared(index, &prep, effects, status_count, heavy, skipped))
    }

    fn prepare(&self, index: usize, mode: &Value, profile: &Value, cycle: bool, part: bool) -> SimResult<ModsPrep> {
        if let Some(reason) = mode["unavailableReason"].as_str().filter(|_| mode["behaviorKind"] == "ability-action") {
            return Err(reason.to_owned());
        }
        if mode["behaviorKind"] == "auxiliary-melee" { return Err("此模式是远程武器的辅助近战攻击".into()); }
        let full = &mode["damage"];
        let perfect = &self.mode_profile("charge-profiles", index)["perfect"];
        let perfect_release = !part && perfect["paysOff"] == true
            && self.req.scenario.state.and_then(|state| state.get("perfectCharge")) != Some(&Value::Bool(false))
            && full["projectile"] == perfect["fullProjectile"]
            && (num(&full["total"]) - num(&perfect["fullTotal"])).abs() <= 0.02;
        let damage = if perfect_release { &perfect["damage"] } else { full };
        let draw_ratio = if perfect_release { num(&perfect["ratio"]) } else { 1.0 };
        let base = named(&damage["types"]);
        if base.is_empty() { return Err("射击模式缺少伤害数据".into()); }
        let base_total = psum(base.iter().map(|(_, v)| *v));
        let spool_damage_scale = if index == 0 && !part {
            let expected = match self.path {
                "/Lotus/Weapons/Grineer/KuvaLich/LongGuns/Kohm/KuvaKohm" => Some(10.0),
                "/Lotus/Weapons/Grineer/LongGuns/GrnSpark/GrnSparkRifle"
                | "/Lotus/Weapons/Grineer/Pistols/GrnKohmPistol/GrnKohmPistol"
                | "/Lotus/Weapons/Grineer/Pistols/GrnDWUniques/GrnTwinKohmaks" => Some(15.0),
                _ => None,
            };
            if expected.is_some_and(|want| (base_total - want).abs() <= 0.02) { 2.0 } else { 1.0 }
        } else { 1.0 };
        let scaling = nonzero(&mode["chargeDamageMultiplier"], 1.0) * spool_damage_scale;
        let continuous = mode["trigger"] == "/Lotus/Language/Menu/Loadout_TriggerContinous";
        let native_multishot = nonzero(&mode["multishot"], 1.0);
        let proc = num(&damage["procChance"]);
        let force = forced(&damage["forcedProcs"]);
        let is_incarnon = if self.req.exported_mode_panel { truth(&self.req.weapon["isIncarnonForm"]) }
            else { self.is_incarnon(index) };
        let pool = self.incarnon["pool"].as_f64().filter(|v| *v > 0.0);
        let radial = matches!(text(&damage["source"]), "ExplosiveAttack" | "RadialDamage" | "EmbedDeathAttack" | "StackingAttack");
        let charge = &profile["charge"];
        let battery = &profile["battery"];
        let reload_each = truth(self.mode_profile("reload-after-shot", index));
        let rr = rows(&mode["falloffRange"]);
        let falloff = rr.first().and_then(Value::as_f64).zip(rr.get(1).and_then(Value::as_f64))
            .zip(mode["falloffMinDamage"].as_f64().map(|min| min * spool_damage_scale))
            .map(|((start, end), min)| (start, end, min));
        let mut notes = Vec::new();
        if !part && truth(&damage["components"]) && !["radial", "radials", "lingering", "pureRadial"]
            .iter().any(|k| truth(&profile[*k])) {
            notes.push(("projectile-component-damage-unapplied".into(),
                format!("{}: unsupported[projectile-component-damage-unapplied]", self.path)));
        }
        let co = &self.reference["coProfiles"][self.path][index.to_string()];
        let co = if (num(&co["directTotal"]) - psum(base.iter().map(|(_, v)| *v))).abs() <= 0.02
            && co["projectile"] == damage["projectile"] { co } else { &Value::Null };
        let passive = self.passive;
        let copy = &mode["multishotCopy"][if part { "radial" } else { "direct" }];
        Ok(ModsPrep {
            melee: self.req.melee,
            compression: profile["compression"]["radius"].as_f64().map(|radius| {
                let c = &profile["compression"];
                (radius, c["takesRadiusMods"].as_bool().unwrap_or(true), c["reads_radius_m"].as_f64(),
                    c["effectiveness"].as_f64().unwrap_or(1.0), c["stacking"] == "adds")
            }),
            base: base.into_iter().map(|(name, value)| (mods::intern(&name), value * scaling)).collect(),
            innate: rows(&self.req.weapon["innateElements"]).iter().filter_map(|entry| {
                Some((entry["damageType"].as_str()?.to_owned(), entry["value"].as_f64()?))
            }).collect(),
            aiming: self.req.scenario.aiming,
            co_base_fraction: co["baseFraction"].as_f64().unwrap_or(1.0),
            gunco_present: truth(co), gunco_base_fraction: co["baseFraction"].as_f64(),
            gunco_independent: co["behavior"] == "independent",
            gunco_exclude: rows(&co["excludeFlatSources"]).iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            direct_source_stack_damage: truth(&profile["directTakesVictimStackDamage"]) && !part,
            notes, distance: if part { None } else { self.req.scenario.distance }, falloff,
            speed_falloff: !rr.is_empty(),
            independent_slam_damage: true,
            innate_multishot: native_multishot, native_ignore_fire_iterations: truth(&mode["nativeIgnoreFireIterations"]),
            per_pellet_proc: proc / native_multishot.max(1.0),
            incarnon_form: is_incarnon, incarnon_pool: pool,
            incarnon_cycle_seconds: pool.filter(|_| cycle && is_incarnon)
                .map(|_| num(&self.incarnon["enterSeconds"]) + num(&self.incarnon["exitSeconds"])),
            incarnon_cycle: cycle,
            base_magazine: nonzero(&self.req.weapon["magazineSize"], nonzero(&profile["magazine"], if matches!(text(&self.req.weapon["slot"]), "primary" | "secondary") { 6.0 } else { 0.0 })),
            reload_every_shot: reload_each && !is_incarnon,
            reload_base: if num(&mode["reloadTime"]) == 0.0 { Num::F(0.0) } else { numeric(&mode["reloadTime"], Num::F(0.0)) },
            shell: profile["reloadPerShell"].as_f64().map(|per| (num(&profile["reloadStart"]), per, num(&profile["reloadEnd"]))),
            battery: battery["regenPerSecond"].as_f64().map(|regen| (numeric(&battery["delayEmptySeconds"], Num::F(0.0)),
                regen, battery["emptyAnimationSeconds"].as_f64(), num(&battery["delayPartialSeconds"]))),
            crit_chance: numeric(&damage["critChance"], Num::F(0.0)),
            crit_multiplier: numeric(&damage["critMultiplier"], Num::F(1.0)),
            fire_rate: if index == 2 && profile["onosCharge"].is_object() {
                Num::F(1.0 / num(&profile["onosCharge"]["postFireSeconds"]))
            } else if num(&mode["fireRate"]) == 0.0 { Num::F(0.0) }
            else { numeric(&mode["fireRate"], Num::F(0.0)) },
            charge_scales: charge["scalesWithFireRate"].as_bool().unwrap_or(self.req.weapon["slot"] != "arch_gun"),
            charge_seconds: num(&charge["seconds"]) * draw_ratio, bow_draw: if truth(&profile["bow"]) { Some(num(&profile["drawSeconds"]) * draw_ratio) } else { None },
            continuous, radial_only: radial,
            ignore_headshot_bonus: Some(!radial && !part &&
                (damage["ignoreHeadshotBonus"].as_bool().unwrap_or_else(||
                    truth(&self.reference["projectileHeadshot"][text(&damage["projectile"])]))
                || damage["impactIgnoreHeadshotBonus"].as_bool().unwrap_or_else(||
                    damage["projectile"].as_str().is_some_and(|p|
                        self.reference["impactHeadshot"][self.path][index.to_string()].as_str() == Some(p))))),
            copy: truth(copy).then(|| (copy["scale"].as_f64().unwrap_or(1.0),
                copy.get("critChance").map(|v| numeric(v, Num::F(0.0))), copy["critMultiplier"].as_f64(), copy["procChance"].as_f64())),
            super_crit: passive["superCritOnStatus"]["chance"].as_f64().filter(|_| !is_incarnon)
                .map(|v| (v, num(&passive["superCritOnStatus"]["critChance"]))),
            super_status: passive["superStatusOnCrit"]["chance"].as_f64().filter(|_| !is_incarnon)
                .map(|v| (v, num(&passive["superStatusOnCrit"]["statusChance"]))),
            orb_stacks: 1, forced: force, ammo_cost: nonzero(&mode["ammoCost"], 1.0), ..ModsPrep::default()
        })
    }

    pub fn reduce_prepared(&self, index: usize, prep: &ModsPrep, effects: &[Effect], status_count: f64,
        heavy: bool, skipped: &[String]) -> ModdedFields {
        let innate = self.innate_effects(index);
        let installed = || effects.iter().chain(innate);
        let mut entries: Vec<_> = installed().filter(|effect| !matches!(effect.upgrade.as_str(), super::mod_runtime::CONSECUTIVE_DAMAGE | crate::data::MQ_AUGMENT_EFFECT))
            .enumerate().map(|(index, effect)| {
                let value = if effect.double_on_heavy_melee && heavy && self.req.melee { 2.0 * effect.value } else { effect.value };
                (effect.classify(index, self.req, heavy), value)
            }).collect();
        let mut add = |source, upgrade, operation, value| {
            let effect = Effect::export(&json!({"upgradeType": upgrade,
                "operation": operation, "valuePerRank": value}), source);
            entries.push((effect.classify(entries.len(), self.req, heavy), effect.value));
        };
        let fire_rate = self.req.scenario.elemental_ammo.fire_rate;
        if fire_rate > 0.0 {
            add("external:demonium-rune", "WEAPON_FIRE_RATE", "STACKING_MULTIPLY", fire_rate);
        }
        if let Some(state) = self.req.scenario.state {
            // WFSim fd6b14e7f58a 将两种连结视为可独立启用的场景条件。
            let active = |key| state.get(key).and_then(Value::as_bool) == Some(true);
            if active("reinforcedBond") && matches!(text(&self.req.weapon["slot"]), "primary" | "secondary") {
                add("external:reinforced-bond", "WEAPON_FIRE_RATE", "STACKING_MULTIPLY", 0.60);
            }
            if active("tenaciousBond") {
                add("external:tenacious-bond", "RUNTIME_FINAL_CRIT_DAMAGE", "ADD", 1.2);
            }
        }
        let mut fields = mods::apply_prepared_mods(prep, &entries, skipped.to_vec(), status_count);
        if index == 2 && self.profile(index)["onosCharge"].is_object() {
            fields.ammo_cost = num(&self.profile(index)["onosCharge"]["powerCost"]);
        }
        if prep.melee {
            fields.initial_combo += super::melee::initial_combo(&self.data.mechanics["melee-mechanics"], self.req.weapon);
        }
        if prep.continuous && prep.innate_multishot > 1.0 && matches!(text(&self.req.weapon["nameEn"]),
            "Phage" | "Phantasma" | "Phantasma Prime") {
            // 中心一束独立于多重，只有外围射线取装备后的倍率。
            fields.multishot = 1.0 + (prep.innate_multishot - 1.0) * (fields.multishot / prep.innate_multishot);
        }
        if self.req.scenario.spread && !fields.radial_only && !fields.continuous {
            let spread = &self.data.mechanics.get("deferred-spread-profiles").unwrap_or(&Value::Null)["profiles"][self.path];
            if spread["fireMode"] == index {
                if let Some(distance) = self.req.scenario.distance.filter(|distance| *distance > 0.0) {
                    let scope = if self.req.scenario.aiming { "spreadAim" } else { "spreadHip" };
                    let terms: Vec<_> = installed().filter(|e| e.upgrade == "WEAPON_SPREAD" && e.classify(0, self.req, heavy).status == 0)
                        .map(|e| (wfcore_lib::co::op_code(&e.operation), e.value)).collect();
                    let angle = wfcore_lib::co::combine(num(&spread[scope]["min_deg"]), &[&terms], None).max(0.0);
                    let radius = num(&spread["bodyRadiusM"]);
                    if angle > 0.0 && distance - radius > radius {
                        let threshold = (radius / (distance - radius)).asin().to_degrees();
                        fields.hit_probability = (threshold / angle).clamp(0.0, 1.0);
                        fields.multishot *= fields.hit_probability;
                    }
                }
            }
        }
        fields
    }
}

const PROC_TYPES: [(&str, &str); 13] =
    [("PT_KNOCKBACK", "DT_IMPACT"), ("PT_FRAILTY", "DT_PUNCTURE"), ("PT_BLEEDING", "DT_SLASH"),
     ("PT_IMMOLATION", "DT_FIRE"), ("PT_CHILLED", "DT_FREEZE"), ("PT_ELECTROCUTION", "DT_ELECTRICITY"),
     ("PT_POISONED", "DT_POISON"), ("PT_FLASHBANG", "DT_EXPLOSION"), ("PT_RAD_TOX", "DT_RADIATION"),
     ("PT_ASPHYXIATION", "DT_GAS"), ("PT_MAGNETIZED", "DT_MAGNETIC"), ("PT_INFECTED", "DT_VIRAL"),
     ("PT_CAUSTIC_BURN", "DT_CORROSIVE")];

pub(super) fn proc_type(proc: &str) -> Option<&'static str> {
    PROC_TYPES.iter().find(|(name, _)| *name == proc).map(|(_, dtype)| *dtype)
}

fn forced(raw: &Value) -> Vec<(String, f64)> {
    PROC_TYPES.into_iter().filter_map(|(proc, dtype)| {
        let count = rows(raw).iter().filter(|value| *value == proc).count();
        (count > 0).then(|| (dtype.to_owned(), count as f64))
    }).collect()
}

pub(super) fn core(fields: &ModdedFields, types: &mut Types, faction: &str, bracket: f64) -> Core {
    let damage_types = fields.damage_types.0.iter().map(|&(id, value)| (types.id(&mods::name(id)), value)).collect();
    let mut vector = |items: &[(String, f64)]| items.iter().map(|(name, v)| (types.id(name), *v)).collect();
    let proc_duration_types = vector(&fields.proc_duration_types);
    let proc_max_stacks = vector(&fields.proc_max_stacks);
    let native_forced_procs = vector(&fields.native_forced_procs);
    let independent_proc_chances = vector(&fields.independent_proc_chances);
    let faction_mod = |name| fields.faction_damage_multipliers.iter().find(|(k, _)| k == name).map_or(1.0, |(_, v)| *v);
    Core {
        damage_types, dot_base_damage: Some(fields.dot_base_damage),
        crit_chance: fields.crit_chance.f(), crit_multiplier: fields.crit_multiplier,
        noncrit_damage_multiplier: fields.noncrit_damage_multiplier, double_crit_chance: fields.double_crit_chance,
        falloff_multiplier: fields.falloff_multiplier, faction_all: faction_mod(""), faction_target: faction_mod(faction),
        faction_bracket: bracket, multishot: fields.multishot, continuous: fields.continuous,
        radial_only: fields.radial_only, ignore_headshot_bonus: fields.ignore_headshot_bonus.unwrap_or(false),
        area_direct: fields.area_direct, bodyshot_crit_multiplier: fields.bodyshot_crit_multiplier,
        weakpoint_crit_chance_bonus: fields.weakpoint_crit_chance_bonus.f(),
        base_crit_chance: fields.base_crit_chance.f(), weakpoint_crit_chance_relative: fields.weakpoint_crit_chance_relative.f(),
        headshot_bonus_multiplier: fields.headshot_bonus_multiplier, weakpoint_damage_bonus: fields.weakpoint_damage_bonus,
        mercy_weakpoint_damage: fields.mercy_weakpoint_damage, weakpoint_void_proc_seconds: fields.weakpoint_void_proc_seconds,
        bodyshot_status_chance_bonus: 0.0,
        status_chance: fields.status_chance, proc_duration_multiplier: fields.proc_duration_multiplier,
        proc_duration_types, proc_max_stacks, proc_damage_multiplier: fields.proc_damage_multiplier,
        native_forced_procs, independent_proc_chances,
        crit_proc_chances: fields.crit_proc_chances.map(|v| vec![(tables::SLASH, v.f())]).unwrap_or_default(),
        impact_proc_conversions: fields.impact_proc_conversions.iter().map(|(name, v)| (types.id(name), v.clone())).collect(),
        fire_rate: fields.fire_rate.f(),
        dot_elemental_multipliers: fields.dot_elemental_multipliers.iter().map(|(name, v)| (types.id(name), *v)).collect(),
        extra_hits: fields.extra_hits.iter().map(|(name, v, forced)| (types.id(name), *v, *forced)).collect(),
        low_crit_threshold: fields.low_crit_threshold, low_crit_damage_base: fields.low_crit_damage_base,
        low_crit_damage_bonus: fields.low_crit_damage_bonus,
    }
}

pub(super) fn replay_stats(fields: &ModdedFields, core: Core) -> Stats {
    Stats {
        magazine: fields.magazine, ammo_cost: fields.ammo_cost, fire_rate: core.fire_rate,
        reload_time: fields.reload_time.f(), transform_time_scale: fields.transform_time_scale.f(),
        stack_native_fraction: fields.stack_native_fraction, stackable_hit_event: fields.stackable_hit_event,
        multishot: core.multishot, continuous: core.continuous, radial_only: core.radial_only,
        crit_chance: core.crit_chance, crit_multiplier: core.crit_multiplier,
        bodyshot_crit_multiplier: core.bodyshot_crit_multiplier, weakpoint_crit_chance_bonus: core.weakpoint_crit_chance_bonus,
        base_crit_chance: core.base_crit_chance, weakpoint_crit_chance_relative: core.weakpoint_crit_chance_relative,
        status_chance: core.status_chance, proc_duration_multiplier: core.proc_duration_multiplier,
        proc_damage_multiplier: core.proc_damage_multiplier, damage_types: core.damage_types.clone(),
        native_forced_procs: core.native_forced_procs.clone(), independent_proc_chances: core.independent_proc_chances.clone(),
        has_crit_procs: !core.crit_proc_chances.is_empty(),
        first_shot_damage_bonus: fields.first_shot_damage_bonus, cold_stack_damage: fields.cold_stack_damage.f(),
        base_damage_bracket: fields.base_damage_bracket, frozen_damage_multiplier: fields.frozen_damage_multiplier,
        bow_draw: fields.bow_draw_seconds, charge_time: fields.charge_seconds,
        initial_combo: fields.initial_combo, heavy_charge_speed: fields.heavy_charge_speed,
        projectile_speed_multiplier: fields.projectile_speed_multiplier,
        reflection_explosion_chance: fields.reflection_explosion_chance, throw_damage_bonus: fields.throw_damage_bonus.f(),
        combo_duration: fields.combo_duration, combo_extra_chance: fields.combo_extra_chance.f(),
        combo_miss_chance: fields.combo_miss_chance.f(), heavy_attack_efficiency: fields.heavy_attack_efficiency,
        victim_full_crit_chance: fields.victim_full_crit_chance.f(), victim_full_crit_damage: fields.victim_full_crit_damage,
        victim_low_health_multiplier: fields.victim_low_health_multiplier, ammo_pool_multishot_cost: fields.ammo_pool_multishot_cost,
        ammo_pool_damage_bonus: fields.ammo_pool_damage_bonus, slam_damage_ratio: fields.slam_damage_ratio,
        incarnon_charge_multiplier: fields.incarnon_charge_multiplier, core, ..Stats::default()
    }
}

pub(super) fn interval(fields: &ModdedFields) -> f64 {
    fields.bow_draw_seconds.unwrap_or_else(|| {
        let rate = fields.fire_rate.f();
        if rate > 0.0 { 1.0 / rate + fields.charge_seconds } else { f64::INFINITY }
    })
}

pub(super) fn attack_rate(fields: &ModdedFields) -> f64 {
    let interval = interval(fields);
    let fire_rate = fields.fire_rate.f();
    let cost = if fields.ammo_cost == 0.0 && fields.bow_draw_seconds.is_some() { 1.0 } else { fields.ammo_cost };
    if fields.magazine == 0.0 || fire_rate == 0.0 || cost == 0.0 {
        return if interval > 0.0 { 1.0 / interval } else { fire_rate };
    }
    let shots = fields.magazine / cost;
    shots / (shots * interval + fields.reload_time.f())
}
