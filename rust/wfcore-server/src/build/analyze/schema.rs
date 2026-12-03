//! Validate the public wire shape before normalization can discard or shadow fields.
use super::{Map, SimResult, Value};

pub(super) struct ReadOptions {
    pub reuse_incarnon_witness: bool,
    pub use_baked_incarnon_baselines: bool,
}

impl ReadOptions {
    pub fn parse(fields: &Map<String, Value>) -> SimResult<Self> {
        validate("analysis", fields)?;
        let flag = |key| fields.get(key).and_then(Value::as_bool).unwrap_or(false);
        Ok(Self { reuse_incarnon_witness: flag("_reuseIncarnonWitness"),
            use_baked_incarnon_baselines: flag("_useBakedIncarnonBaselines") })
    }
}

const ANALYSIS: &[&str] = &["weapon", "weaponType", "sourceWeapon", "sourceDisposition", "disposition",
    "profile", "metric", "stats", "rivenCard", "rank", "fireMode", "slotCount", "progressToken",
    "incarnonChoices", "kitgunParts", "arcanes", "exilus", "specialSlotPolarities", "stancePath",
    "innateElement", "innateElementValue", "progenitorElement", "progenitorBonus", "elementTarget",
    "excludeFactionMods", "requiredMods", "forbiddenMods", "minFill", "maxFill", "includeReoptimizedContributions",
    "meleeRoute", "meleeCombo", "timelineSeconds", "benchmarkTarget", "scenario",
    "_reuseIncarnonWitness", "_useBakedIncarnonBaselines", "_searchBudgetSeconds"];
const TARGET: &[&str] = &["enemy", "level", "steelPath", "headshotChance", "hitLocation", "windowSeconds",
    "armourStrip", "armorStrip", "elementalArmourStrip", "elementalArmorStrip", "damageModel", "defenseSnapshot",
    "customDefense", "enemyEnhancements", "enhancements"];
const ENHANCEMENTS: &[&str] = &["eximus", "archimedea", "empowered", "playerCount", "magneticStacks",
    "noOverguard", "shieldOverride", "steelPath"];
const SCENARIO: &[&str] = &["aiming", "incarnonCycle", "heavyAttack", "distance", "nearestEnemyDistance",
    "cloaked", "comboTier", "triggerPolicy", "detonationDelaySeconds", "detonationBatchSize",
    "combatState", "modelSpread", "headshotChance", "perfectReload", "beaconGuided"];
const COMBAT: &[&str] = &["gaugeChargingHeadshots", "channeling", "overshields", "frameArmor", "sprintMultiplier",
    "energyPool", "frameShield", "aimGliding", "sliding", "infiniteAmmo", "zymosChildOverlap", "meleeRoute",
    "meleeStance", "meleeCombo", "meleeTargetDistance", "selfShieldBreakForced", "selfShieldBreakAt",
    "selfShieldBreakInterval", "selfOverguardBreakAt", "selfOverguardBreakInterval", "selfShieldHitAt",
    "selfShieldHitInterval", "equipFromPrimaryAt", "equipFromPrimaryInterval", "perfectCharge", "abilityUseAt",
    "abilityUseInterval", "energySpent", "energySpendPerSecond", "abilityUses"];

fn allowed(parent: &str, key: &str) -> bool {
    let has = |set: &[&str]| set.contains(&key);
    match parent {
        "analysis" => has(ANALYSIS) || has(TARGET) || has(SCENARIO) || has(ENHANCEMENTS),
        "benchmarkTarget" => key == "path" || has(TARGET) || has(ENHANCEMENTS),
        "scenario" => has(SCENARIO) || has(ENHANCEMENTS) || matches!(key, "armourStrip" | "armorStrip" | "elementalArmourStrip" | "elementalArmorStrip"),
        "enemyEnhancements" | "enhancements" => has(ENHANCEMENTS),
        "combatState" => has(COMBAT),
        "defenseSnapshot" | "customDefense" => has(&["health", "armour", "armor", "shield", "healthType",
            "armourType", "armorType", "shieldType", "baseLevel", "factionResistance"]),
        "rivenCard" => has(&["rank", "polarity"]),
        "stats" => has(&["code", "value", "negative", "label", "unit"]),
        "arcanes" => has(&["path", "query", "rank", "stacks", "uptime", "triggerRate"]),
        "exilus" => has(&["mode", "query", "path", "rank"]),
        "specialSlotPolarities" => has(&["stance", "exilus"]),
        "incarnonChoices" => matches!(key.trim().to_ascii_lowercase().as_str(),
            "2" | "3" | "4" | "5" | "tier2" | "tier3" | "tier4" | "tier5"),
        _ => false,
    }
}

fn validate(parent: &str, fields: &Map<String, Value>) -> SimResult<()> {
    for (key, value) in fields {
        let key = key.as_str();
        if !allowed(parent, key) { return Err(format!("unsupported field {parent}.{key}")); }
        let valid = match key {
            "_reuseIncarnonWitness" | "_useBakedIncarnonBaselines" => value.is_boolean(),
            "_searchBudgetSeconds" => value.as_f64().is_some_and(|v| v.is_finite() && v > 0.0),
            "progressToken" => value.as_str().is_some_and(|s| (1..=64).contains(&s.chars().count())),
            _ if value.is_null() => matches!(key, "profile" | "metric" | "weaponType" | "sourceDisposition" |
                "disposition" | "kitgunParts" | "arcanes" | "exilus" | "incarnonChoices" | "timelineSeconds" |
                "benchmarkTarget" | "scenario" | "defenseSnapshot" | "customDefense" | "damageModel" |
                "shieldOverride" | "playerCount" | "enemyEnhancements" | "enhancements" | "specialSlotPolarities" |
                "stancePath" | "elementTarget" | "innateElement" | "progenitorElement" | "distance" | "nearestEnemyDistance" |
                "minFill" | "maxFill" | "requiredMods" | "forbiddenMods") || parent == "specialSlotPolarities" ||
                (parent == "arcanes" && matches!(key, "stacks" | "uptime" | "triggerRate" | "rank")) ||
                (key == "fireMode" && parent == "analysis"),
            _ if matches!(parent, "incarnonChoices" | "specialSlotPolarities") => value.is_string(),
            "stats" | "arcanes" => {
                let rows = value.as_array().ok_or_else(|| format!("{key} must be an array"))?;
                for row in rows {
                    validate(key, row.as_object().ok_or_else(|| format!("{key} requires objects"))?)?;
                }
                true
            }
            "benchmarkTarget" | "scenario" | "combatState" | "enemyEnhancements" | "enhancements" |
            "defenseSnapshot" | "customDefense" | "rivenCard" | "exilus" | "incarnonChoices" | "specialSlotPolarities" => {
                validate(key, value.as_object().ok_or_else(|| format!("{key} must be an object"))?)?;
                true
            }
            "kitgunParts" | "requiredMods" | "forbiddenMods" => value.as_array().is_some_and(|v| v.iter().all(Value::is_string)),
            "negative" | "excludeFactionMods" | "includeReoptimizedContributions" | "steelPath" | "eximus" | "archimedea" | "empowered" |
            "noOverguard" | "aiming" | "incarnonCycle" | "heavyAttack" | "cloaked" | "modelSpread" |
            "perfectReload" | "beaconGuided" | "gaugeChargingHeadshots" | "channeling" | "overshields" |
            "aimGliding" | "sliding" | "infiniteAmmo" | "selfShieldBreakForced" | "perfectCharge" => value.is_boolean(),
            "rank" if matches!(parent, "analysis" | "rivenCard") => value.as_u64().is_some_and(|n| n <= 8),
            "slotCount" => value.as_u64().is_some_and(|n| (1..=8).contains(&n)),
            "minFill" | "maxFill" => value.as_u64().is_some_and(|n| n <= 8),
            "disposition" | "sourceDisposition" => value.as_f64().is_some_and(|n| n > 0.0 && n <= 2.0),
            "headshotChance" | "armourStrip" | "armorStrip" | "elementalArmourStrip" | "elementalArmorStrip" | "uptime" =>
                value.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)),
            "windowSeconds" => value.as_f64().is_some_and(|n| (0.1..=600.0).contains(&n)),
            "rank" | "fireMode" | "level" | "baseLevel" | "playerCount" |
            "magneticStacks" | "comboTier" | "detonationBatchSize" | "abilityUses" => value.is_u64(),
            "timelineSeconds" | "triggerRate" => value.is_number() || value.as_str().is_some_and(|s| s.parse::<f64>().is_ok_and(f64::is_finite)),
            "code" => value.is_string() || value.is_number(),
            "weapon" | "weaponType" | "sourceWeapon" | "profile" | "metric" | "enemy" | "path" | "query" |
            "mode" | "label" | "unit" | "polarity" | "stancePath" | "innateElement" | "progenitorElement" |
            "elementTarget" | "hitLocation" | "damageModel" | "healthType" | "armorType" | "armourType" |
            "shieldType" | "factionResistance" | "triggerPolicy" | "meleeRoute" | "meleeCombo" |
            "meleeStance" | "zymosChildOverlap" => value.is_string(),
            "energySpendPerSecond" => value.as_f64().is_some_and(|v| wfcore_lib::periodic::energy_rate(v).is_ok()),
            _ => value.is_number(),
        };
        if !valid { return Err(format!("invalid value for {parent}.{key}")); }
    }
    Ok(())
}
