//! 从导出的攻击、动画事件和武器重击属性构造逐击循环。

use super::{num, rows, text, truth, Request, SimResult};
use crate::data::EngineData;
use super::weapon::ReplayPart;
use serde_json::{json, Value};
use std::borrow::Cow;
use wfcore_lib::replay::{HitSpec, MeleeHit, MeleeSegment, MeleeSpec, Types};

pub(super) const ROUTES: [&str; 5] = ["combo", "slam", "slamBullet", "slamContinuous", "glaive"];
const CONTEXTS: [&str; 4] = ["CC_GROUND", "CC_GROUND_BRANCH_A", "CC_GROUND_BRANCH_B", "CC_GROUND_BRANCH_C"];

fn get(value: &Value, default: f64) -> f64 { value.as_f64().unwrap_or(default) }
fn nonzero(value: &Value, default: f64) -> f64 { value.as_f64().filter(|v| *v != 0.0).unwrap_or(default) }

#[derive(Clone)]
struct Hit {
    kind: &'static str,
    at: f64,
    atten: f64,
    proc_atten: f64,
    procs: Value,
    combo_hits: f64,
    pct: Value,
    damage_type: Option<String>,
    crit: Option<f64>,
    crit_mult: Option<f64>,
    can_crit: bool,
    lands: bool,
    component: Option<(ReplayPart, Value)>,
    heavy: bool,
    combo_mult: bool,
    consumes: bool,
    radial: bool,
    slam: bool,
    phase: u8,
    throw: bool,
    bounce: bool,
    no_co: bool,
}

impl Hit {
    fn new(kind: &'static str, at: f64, props: &Value) -> Self {
        Self { kind, at, atten: get(&props["atten"], 1.0), proc_atten: get(&props["procAtten"], 1.0),
            procs: props["extraProcs"].clone(), combo_hits: get(&props["comboHits"], 1.0),
            pct: props["damagePct"].clone(), damage_type: None, crit: None, crit_mult: None,
            can_crit: true, lands: true, component: None, heavy: false, combo_mult: false, consumes: false, radial: false,
            slam: false, phase: 0, throw: false, bounce: false, no_co: false }
    }
}

// The charged projectile and its recall carry their own elemental base, crit and status.
fn glaive_damage(weapon: &Value, projectile: &Value, kind: &str) -> Option<Value> {
    let source = projectile["path"].as_str().filter(|p| !p.is_empty())?;
    let part = rows(&weapon["heavyAttack"]["components"]).iter().find(|part|
        part["kind"] == kind && part["source"] == source && part["damage"]["types"].is_object())?;
    let mut damage = part["damage"].clone();
    // The throw schedule installs the forced procs for each impact once.
    damage.as_object_mut()?.remove("forcedProcs");
    Some(damage)
}

struct Segment {
    fixed: f64,
    anim: f64,
    charge: bool,
    flight: bool,
    hit: Option<Hit>,
}

impl Segment {
    fn new(fixed: f64, anim: f64, hit: Option<Hit>) -> Self {
        Self { fixed, anim, hit, charge: false, flight: false }
    }
}

pub(super) struct SlamBase {
    pub scale: f64,
    pub damage_type: Option<String>,
    pub proc_chance: Option<f64>,
}

const SAMPOTES: &str = "/Lotus/Weapons/Tenno/Melee/Hammer/DaxDuviriHammer/DaxDuviriHammerWeapon";

// WFSim data/weapons/melee/sampotes_heavy_slam.yaml, aligned_z profile.
pub(super) struct SlamWave {
    hit: Hit,
    delays: Vec<f64>,
}

impl SlamWave {
    // Distances are measured from the landing point along the player's facing.
    // WFSim's single humanoid target extends 0.25 m from its centre.
    fn surface_distance(distance: f64) -> f64 { (distance - 0.25).max(0.0) }

    fn sampotes(hit: &Hit, distance: f64) -> Self {
        let mut delays = Vec::new();
        for step in 0..4 {
            let forward = 4.0 * f64::from(step + 1);
            for angle in [-30.0_f64, 0.0, 30.0] {
                let lateral = forward * angle.to_radians().tan();
                if Self::surface_distance((forward - distance).hypot(lateral)) <= 5.0 {
                    delays.push(0.3 * f64::from(step));
                }
            }
        }
        Self { hit: hit.clone(), delays }
    }
}

pub(super) struct Schedule {
    pub slam_base: Option<SlamBase>,
    pub slam_wave: Option<SlamWave>,
    pub route: String,
    detonate_status: bool,
    label: String,
    combo: Option<String>,
    stance: Option<String>,
    pub notes: Vec<String>,
    segments: Vec<Segment>,
    combo_spec: Value,
    crit: f64,
    crit_mult: f64,
}

fn wait_fraction(attack: &Value) -> Option<f64> {
    rows(&attack["events"]).iter().filter(|e| text(&e["event"]).starts_with("WaitStart"))
        .filter_map(|e| e["t"].as_f64()).reduce(f64::min)
}

fn combo_segments(attacks: &[&Value], slams: &[Value]) -> Vec<Segment> {
    let mut result = Vec::new();
    for (index, attack) in attacks.iter().enumerate() {
        let duration = nonzero(&attack["duration"], 0.5);
        let end = if index + 1 < attacks.len() { duration * wait_fraction(attack).unwrap_or(1.0) } else { duration };
        let events = rows(&attack["hits"]);
        let swings = rows(&attack["swings"]);
        let mut hits: Vec<_> = (0..events.len().max(1)).map(|i| {
            let at = events.get(i).map_or(0.5, |event| get(&event["t"], 0.5));
            Hit::new("sweep", at, swings.get(i).filter(|v| truth(v)).unwrap_or(attack))
        }).collect();
        for event in rows(&attack["events"]) {
            let name = text(&event["event"]);
            if name.is_empty() || name == "GroundAttackEffect" { continue; }
            if let Some(slam) = slams.iter().rev().find(|s| s["event"] == name && get(&s["radius"], 1.0) > 0.0) {
                let mut hit = Hit::new("slam", num(&event["t"]), &Value::Null);
                hit.atten = nonzero(&slam["attenuation"], 1.0);
                hit.procs = slam["forcedProcs"].clone();
                hit.can_crit = false;
                hit.radial = true;
                hit.slam = true;
                hits.push(hit);
            }
        }
        hits.sort_by(|a, b| a.at.total_cmp(&b.at));
        let mut previous: f64 = 0.0;
        for hit in hits {
            let at = (hit.at.max(0.0) * duration).min(end);
            result.push(Segment::new(0.0, (at - previous).max(0.0), Some(hit)));
            previous = previous.max(at);
        }
        result.push(Segment::new(0.0, (end - previous).max(0.0), None));
    }
    result
}

fn loop_rate(segments: &[Segment]) -> f64 {
    let seconds = segments.iter().map(|s| s.fixed + s.anim).sum::<f64>();
    let damage = segments.iter().filter_map(|s| s.hit.as_ref()).map(|h| h.atten).sum::<f64>();
    if seconds > 0.0 { damage / seconds } else { 0.0 }
}

pub(super) fn initial_combo(reference: &Value, weapon: &Value) -> f64 {
    num(&record(reference, weapon)["combo"]["initial"])
}

pub(super) fn max_starting_tier(reference: &Value, weapon: &Value) -> u64 {
    let row = record(reference, weapon);
    let combo = &row["combo"];
    let base = nonzero(&combo["baseHits"], 20.0);
    let step = nonzero(&combo["tierStep"], base);
    let cap = nonzero(&combo["cap"], 220.0);
    1 + ((cap - base) / step).max(0.0).floor() as u64
}

fn record<'a>(reference: &'a Value, weapon: &Value) -> Cow<'a, Value> {
    let base = &reference["weapons"][weapon["meleePath"].as_str().unwrap_or(text(&weapon["path"]))];
    let hand = &reference["zaws"][text(&weapon["zawStrike"])][text(&weapon["zawHanded"])];
    if !base.is_object() || !hand.is_object() { return Cow::Borrowed(base); }
    let mut row = base.clone();
    row["tree"] = hand["tree"].clone();
    row["slams"] = json!(rows(&hand["slams"]));
    Cow::Owned(row)
}

fn has_tag(weapon: &Value, tag: &str) -> bool {
    rows(&weapon["compatTags"]).iter().any(|v| text(v).eq_ignore_ascii_case(tag))
}

fn default_route(weapon: &Value, row: &Value) -> &'static str {
    if has_tag(weapon, "GLAIVES_STANCE") && truth(&row["glaive"]) { "glaive" }
    else if has_tag(weapon, "HAMMERS_STANCE") { "slamBullet" }
    else { "combo" }
}

fn charge_time(reference: &Value, row: &Value) -> (f64, bool) {
    let charge = |v: &Value| v["heavy"]["chargeTime"].as_f64().filter(|v| (v - 2.0).abs() > 1e-6);
    if let Some(value) = charge(row) { return (value, false); }
    let mut siblings: Vec<_> = reference["weapons"].as_object().into_iter().flat_map(|m| m.values())
        .filter(|w| w["tree"] == row["tree"]).filter_map(charge).collect();
    siblings.sort_by(f64::total_cmp);
    (siblings.get(siblings.len() / 2).copied().unwrap_or(0.7), true)
}

fn build(reference: &Value, weapon: &Value, route: Option<&str>, stance: Option<&str>,
         combo: Option<&str>, distance: Option<f64>, heavy: bool) -> SimResult<Option<Schedule>> {
    let row = &record(reference, weapon);
    if !truth(row) { return Ok(None); }
    let mut route = route.unwrap_or_else(|| default_route(weapon, row));
    if route == "slamContinuous" && !has_tag(weapon, "HAMMERS_STANCE") && !text(&row["tree"]).ends_with("/HammerMeleeTree") {
        return Err("连续震地需要锤类武器".into());
    }
    let attacks = &reference["attacks"];
    let slams = rows(&row["slams"]);
    let find_slam = |name| slams.iter().rev().find(|v| v["event"] == name);
    let mut notes = Vec::new();
    if row["combo"]["recoveryPerSecond"].is_null() { notes.push("melee-initial-combo-recovery-rate-unverified".into()); }
    notes.push("melee-combo-recovery-event-integration-and-impact-consumption".into());
    if route == "glaive" && !truth(&row["glaive"]) {
        notes.push("melee-route-glaive-unavailable-using-combo".into());
        route = "combo";
    }
    if route.starts_with("slam") && find_slam("HeavySlam").or_else(|| find_slam("MeleeSlam")).is_none() {
        notes.push("melee-route-slam-unavailable-using-combo".into());
        route = "combo";
    }
    let trees = &reference["trees"];
    let tree_path = [stance, row["stance"].as_str(), row["tree"].as_str()].into_iter().flatten()
        .find(|path| CONTEXTS.iter().any(|c| truth(&trees[*path]["contexts"][*c])));
    let tree = tree_path.map_or(&Value::Null, |path| &trees[path]);
    let mut selected_combo = None;
    let mut segments = Vec::new();
    let mut slam_base = None;
    let mut slam_wave = None;
    let damage = &row["damage"];
    let label = match route {
        "combo" if heavy => {
            let path = weapon["heavyAttack"]["meleeTree"].as_str().unwrap_or(text(&row["tree"]));
            let heavy_tree = if truth(&trees[path]) { &trees[path] } else { tree };
            let (charge, guessed) = charge_time(reference, row);
            for path in rows(&heavy_tree["contexts"]["CC_GROUND_HEAVY"]) {
                let attack = &attacks[text(path)];
                if attack.is_null() { continue; }
                let mut strike = combo_segments(&[attack], slams);
                for hit in strike.iter_mut().filter_map(|s| s.hit.as_mut()) {
                    hit.heavy = true;
                    hit.combo_mult = true;
                    hit.combo_hits = 0.0;
                }
                strike.iter_mut().rev().find_map(|s| s.hit.as_mut()).unwrap().consumes = true;
                segments.push(Segment { charge: true, ..Segment::new(charge, 0.0, None) });
                segments.extend(strike);
            }
            if guessed { notes.push("heavy-wind-up-from-class".into()); }
            selected_combo = Some("CC_GROUND_HEAVY".to_owned());
            "heavy-attack"
        }
        "combo" => {
            let mut best = 0.0;
            for context in CONTEXTS {
                if combo.is_some_and(|c| CONTEXTS.contains(&c) && c != context) { continue; }
                let chain: Vec<_> = rows(&tree["contexts"][context]).iter()
                    .filter_map(|p| attacks.get(text(p))).collect();
                if chain.is_empty() { continue; }
                let candidate = combo_segments(&chain, slams);
                let rate = loop_rate(&candidate);
                if segments.is_empty() || rate > best {
                    best = rate;
                    segments = candidate;
                    selected_combo = Some(context.to_owned());
                }
            }
            let Some(label) = selected_combo.as_deref() else { return Ok(None); };
            label
        }
        "slam" | "slamBullet" | "slamContinuous" => {
            let is_heavy = find_slam("HeavySlam").is_some();
            let slam = find_slam(if is_heavy { "HeavySlam" } else { "MeleeSlam" }).unwrap();
            let attack = text(&row[if is_heavy { "heavySlamAttack" } else { "slamAttack" }]);
            let atten = nonzero(&attacks[attack]["atten"], if is_heavy { 3.0 } else { 2.0 });
            let strike = &attacks[text(&tree["aerial"]["BP_CROUCH"])];
            let mut recovery = nonzero(&strike["duration"], 1.0) * wait_fraction(strike).filter(|v| *v != 0.0).unwrap_or(1.0);
            let gravity = 9.8 + 9.0;
            let height: f64 = if route == "slamBullet" { 10.0 } else { 5.0 };
            let fall = (2.0 * height / gravity).sqrt();
            let wait = if route == "slamContinuous" {
                notes.push("continuous-slam-user-cadence-0.2s-minimum-height-no-recovery".into());
                recovery = 0.0;
                0.2
            } else {
                let speed = 2.5 * (2.0_f64 * gravity * 5.0).sqrt();
                let rise = if route == "slamBullet" { (speed - (speed * speed - 2.0 * gravity * height).max(0.0).sqrt()) / gravity }
                    else { fall };
                notes.push(format!("slam-cycle: rise {rise:.2}s + free-fall {fall:.2}s from {height} m (plunge speed not in data)"));
                rise + fall
            };
            // 导出的震地攻击提供中心命中的倍率，Slams 条目提供径向类型和强制异常。
            let mut hit = Hit::new("slam", 0.0, &Value::Null);
            slam_base = Some(SlamBase {
                scale: atten,
                damage_type: slam["damageType"].as_str().map(str::to_owned),
                proc_chance: slam["procChance"].as_f64(),
            });
            hit.procs = slam["forcedProcs"].clone();
            hit.combo_hits = if is_heavy { 0.0 } else { 1.0 };
            hit.heavy = is_heavy;
            hit.combo_mult = is_heavy;
            hit.consumes = is_heavy;
            hit.radial = true;
            hit.slam = true;
            hit.phase = 3;
            if is_heavy && weapon["path"] == SAMPOTES {
                let distance = distance.unwrap_or(0.0);
                slam_wave = Some(SlamWave::sampotes(&hit, distance));
                let height_ratio = if route == "slamContinuous" { 0.0 }
                    else { height / nonzero(&row["fullSlamRadiusHeight"], 10.0) };
                let height_scale = height_ratio.clamp(get(&row["slamRadiusClamps"][0], 0.0),
                    get(&row["slamRadiusClamps"][1], 1.5));
                let radius = num(&slam["radius"]) * height_scale;
                let reach = SlamWave::surface_distance(distance);
                hit.lands = reach <= radius;
                if hit.lands && radius > 0.0 {
                    hit.atten *= 1.0 - (1.0 - get(&slam["falloffMax"], 1.0)) * reach / radius;
                }
            }
            segments.push(Segment::new(wait, 0.0, Some(hit)));
            segments.push(Segment::new(0.0, recovery, None));
            if is_heavy { "heavy-slam" } else { "slam" }
        }
        _ => {
            let glaive = &row["glaive"];
            let projectile = if truth(&glaive["turbo"]) { &glaive["turbo"] } else { &glaive["projectile"] };
            let (charge, guessed) = row["heavy"]["chargeDuration"].as_f64().filter(|v| *v != 0.0)
                .map_or_else(|| charge_time(reference, row), |v| (v, false));
            if guessed { notes.push("heavy-wind-up-from-class".into()); }
            let distance = distance.unwrap_or(10.0);
            let flight = distance / nonzero(&projectile["speed"], 55.0);
            let throw_path = text(&tree["contexts"]["CC_GROUND_HEAVY"][0]);
            let anim = nonzero(&attacks[throw_path]["duration"], 0.7);
            notes.push(format!("glaive-cycle: wind-up {charge}s + throw {anim:.2}s + flight {flight:.2}s ({distance} m)"));
            let amount = num(&damage["amount"]);
            let atten = |value| if amount != 0.0 { value / amount } else { 1.0 };
            let proc = |v: &Value| if num(&damage["procChance"]) != 0.0 { num(v) / num(&damage["procChance"]) } else { 1.0 };
            let blast = num(&projectile["explosion"]);
            let mut direct = Hit::new("glaiveDirect", 0.0, &Value::Null);
            direct.crit = projectile["crit"].as_f64();
            direct.crit_mult = projectile["critMultiplier"].as_f64();
            direct.atten = atten(num(&projectile["amount"]));
            direct.proc_atten = proc(&projectile["procChance"]);
            direct.procs = projectile["forcedProcs"].clone();
            direct.throw = true;
            let mut bounce = direct.clone();
            bounce.kind = "glaiveBounce";
            bounce.atten = atten(blast);
            bounce.proc_atten = proc(projectile.get("explosionProcChance").unwrap_or(&projectile["procChance"]));
            bounce.combo_hits = 0.0;
            bounce.procs = Value::Null;
            bounce.throw = false;
            bounce.radial = true;
            bounce.damage_type = Some("DT_EXPLOSION".into());
            bounce.bounce = true;
            bounce.no_co = true;
            let mut explosion = bounce.clone();
            explosion.kind = "glaiveExplosion";
            explosion.atten = atten(blast * nonzero(&projectile["heavyRecallAtten"], 1.0));
            explosion.procs = projectile["heavyRecallProcs"].clone();
            explosion.bounce = false;
            explosion.heavy = true;
            explosion.combo_mult = true;
            explosion.consumes = true;
            if let Some(damage) = glaive_damage(weapon, projectile, "projectileDirect") {
                direct.component = Some((ReplayPart::GlaiveDirect, damage));
            }
            if let Some(mut damage) = glaive_damage(weapon, projectile, "heavyRecall") {
                damage["source"] = json!("RadialDamage");
                explosion.component = Some((ReplayPart::GlaiveRecall, damage.clone()));
                let recall_total = num(&damage["total"]);
                if recall_total > 0.0 {
                    for amount in damage["types"].as_object_mut().unwrap().values_mut() {
                        *amount = json!(num(amount) * blast / recall_total);
                    }
                    damage["total"] = json!(blast);
                    bounce.component = Some((ReplayPart::GlaiveBounce, damage));
                }
            }
            segments.extend([
                Segment { charge: true, ..Segment::new(charge, anim, None) },
                Segment { flight: true, ..Segment::new(flight, 0.0, Some(direct)) },
                Segment::new(0.0, 0.0, Some(bounce)),
                Segment::new(0.0, 0.0, Some(explosion)),
            ]);
            "heavy-throw-detonate"
        }
    }.to_owned();
    Ok((!segments.is_empty()).then(|| Schedule {
        route: route.into(), detonate_status: weapon["path"] == "/Lotus/Weapons/Tenno/Melee/Scythe/TnChoirScythe/TnChoirScythe", label, combo: selected_combo, stance: tree_path.map(str::to_owned),
        notes, segments, slam_base, slam_wave, combo_spec: row["combo"].clone(), crit: num(&damage["crit"]), crit_mult: num(&damage["critMultiplier"]),
    }))
}

pub(super) fn stance(data: &EngineData, catalog: &[Value], req: &Request<'_>) -> SimResult<Value> {
    let requested = req.body.get("stancePath").filter(|v| !v.is_null() && *v != "");
    if !req.melee {
        if requested.is_some() { return Err("远程武器没有架势槽".into()); }
        return Ok(Value::Null);
    }
    let reference = &data.mechanics["melee-mechanics"];
    let mut candidates: Vec<_> = catalog.iter().filter(|s| has_tag(req.weapon, text(&s["compatTag"]))).map(|s| {
        let path = text(&s["path"]);
        let schedule = build(reference, req.weapon, Some("combo"), Some(path), None, None, false).ok().flatten();
        let rate = schedule.as_ref().filter(|r| r.stance.as_deref() == Some(path))
            .map_or_else(|| num(&s["bestComboData"]["dpsMultiplier"]), |r| loop_rate(&r.segments));
        (s, rate)
    }).collect();
    let preferred = if default_route(req.weapon, &record(reference, req.weapon)) == "glaive" {
        Some("/Lotus/Weapons/Tenno/Melee/MeleeTrees/GlaiveCmbTwoMeleeTree")
    } else { None };
    let name = |v: &Value| v["nameZh"].as_str().unwrap_or(text(&v["nameEn"])).to_lowercase();
    candidates.sort_by(|(a, ar), (b, br)| (a["path"].as_str() != preferred).cmp(&(b["path"].as_str() != preferred))
        .then_with(|| br.total_cmp(ar)).then_with(|| name(a).cmp(&name(b))));
    let Some((first, _)) = candidates.first() else {
        return Ok(json!({"locked": false, "builtIn": false, "path": null, "slotPolarity": req.stance_polarity,
            "capacityGain": 0, "dpsMultiplier": 1.0, "statusRateMultiplier": 1.0, "compatiblePaths": []}));
    };
    let selected = if let Some(path) = requested {
        candidates.iter().find(|(s, _)| s["path"] == *path).map(|(s, _)| *s).ok_or("此武器不兼容请求的架势")?
    } else { first };
    let rank = selected["maxRank"].as_i64().unwrap_or(0);
    let raw = selected["baseDrain"].as_i64().unwrap_or(0) - rank;
    let (drain, relation) = super::loadout::adjust_drain(raw, &selected["polarity"], &req.stance_polarity);
    let combo = &selected["bestComboData"];
    Ok(super::merge(selected.clone(), json!({"rank": rank, "locked": false, "builtIn": false,
        "slotPolarity": req.stance_polarity, "capacityGain": -drain, "matchedCapacityGain": -raw * 2,
        "polarityRelation": relation, "dpsMultiplier": combo["dpsMultiplier"], "statusRateMultiplier": combo["statusRateMultiplier"],
        "bestCombo": combo, "compatiblePaths": candidates.iter().map(|(s, _)| &s["path"]).collect::<Vec<_>>()})))
}

impl Schedule {
    pub fn context(&self) -> Value {
        json!({"route":self.route, "label":self.label, "stance":self.stance, "combo":self.combo})
    }

    pub fn route_note(&self, stance: &Value) -> String {
        let hits: Vec<_> = self.segments.iter().filter_map(|segment| segment.hit.as_ref()).collect();
        let seconds: f64 = self.segments.iter().map(|segment| segment.fixed + segment.anim).sum();
        if self.label == "heavy-attack" {
            return format!("攻击路线：重击连段（{} 击，1.0 攻速下 {seconds:.2} 秒一轮），逐次计算重击蓄力、连击倍率和消耗", hits.len());
        }
        if let Some(radial) = &self.slam_base {
            if let Some(wave) = &self.slam_wave {
                return format!("攻击路线：重击震地（{seconds:.2} 秒一轮），中心爆炸 ×{}，前方三列各四次爆炸，当前距离有 {} 段震波覆盖目标", radial.scale, wave.delays.len());
            }
            if self.route == "slamContinuous" {
                return format!("攻击路线：连续震地（最低跳跃高度、取消后摇，按 0.2 秒一次）；一次范围打击 ×{}（靶在最小范围中心），每击使用当时已恢复的连击并消耗；频率采用用户给定操作条件，不受攻击速度缩短", radial.scale);
            }
            let slam = hits[0];
            let (jump, height) = if self.route == "slam" { ("原地跳到最高点", 5) } else { ("垂直子弹跳", 10) };
            let kind = if slam.heavy { "重击震地" } else { "震地" };
            let damage = match radial.damage_type.as_deref().unwrap_or("武器原始类型") {
                "DT_EXPLOSION" => "爆炸", "DT_IMPACT" => "冲击", "DT_PUNCTURE" => "穿刺",
                "DT_SLASH" => "切割", "DT_FIRE" => "火焰", "DT_FREEZE" => "冰冻",
                "DT_ELECTRICITY" => "电击", "DT_POISON" => "毒素", "DT_RADIATION" => "辐射",
                "DT_GAS" => "毒气", "DT_MAGNETIC" => "磁力", "DT_VIRAL" => "病毒",
                "DT_CORROSIVE" => "腐蚀", "DT_RADIANT" => "虚空", kind => kind,
            };
            let consumption = if slam.heavy { "，按攻击时的连击倍率并消耗连击" } else { "" };
            return format!("攻击路线：{kind}（{jump}，{height} 米，1.0 攻速下 {seconds:.2} 秒一轮）；一次范围打击 ×{}（{damage}，可暴击，靶在中心）{consumption}", radial.scale);
        }
        match self.route.as_str() {
            "combo" => {
                let name = self.stance.as_deref().filter(|path| stance["path"] == *path)
                    .and_then(|_| stance["nameZh"].as_str().or_else(|| stance["nameEn"].as_str()))
                    .or_else(|| self.stance.as_deref().map(|path| path.rsplit('/').next().unwrap_or(path)))
                    .unwrap_or("无架势");
                let combo = match self.combo.as_deref().unwrap_or("") {
                    "CC_GROUND" => "中立", "CC_GROUND_BRANCH_A" => "前进",
                    "CC_GROUND_BRANCH_B" => "前进格挡", "CC_GROUND_BRANCH_C" => "格挡",
                    label => label,
                };
                let multiplier: f64 = hits.iter().map(|hit| hit.atten).sum();
                format!("攻击路线：轻击连段（{name} · {combo}连段，{} 击 / 总倍率 {multiplier}，1.0 攻速下 {seconds:.2} 秒一轮）；逐次命中，连击数从初始连击逐击累加，嗜血类效果按实时档位", hits.len())
            }
            "glaive" => {
                let attenuation = |kind| hits.iter().find(|hit| hit.kind == kind).map_or(0.0, |hit| hit.atten);
                format!("攻击路线：蓄力重投 + 立即引爆（1.0 攻速下 {seconds:.2} 秒一轮）；投掷直击 ×{:.2} + 引爆 ×{:.2}（重击，按攻击时的连击倍率并消耗连击，不吃异况超量）；易爆弹跳 / 易爆速返的弹跳爆炸 ×{:.2} 按弹跳爆炸几率", attenuation("glaiveDirect"), attenuation("glaiveExplosion"), attenuation("glaiveBounce"))
            }
            route => format!("攻击路线：{route}"),
        }
    }

    pub fn resolve(data: &EngineData, req: &Request<'_>, stance: &Value) -> SimResult<Option<Self>> {
        if !req.melee || (req.mode != 0 && !req.scenario.heavy) { return Ok(None); }
        let state = |key| req.scenario.state.and_then(|s| s.get(key)).unwrap_or(&Value::Null);
        let route = state("meleeRoute").as_str().map(|route| if route == "disc" { "combo" } else { route });
        build(&data.mechanics["melee-mechanics"], req.weapon, route,
            state("meleeStance").as_str().filter(|s| !s.is_empty()).or(stance["path"].as_str()), state("meleeCombo").as_str(),
            state("meleeTargetDistance").as_f64(), req.scenario.heavy)
    }

    pub fn spec(&self, tier_keys: Vec<(usize, String, f64)>) -> MeleeSpec {
        let combo = &self.combo_spec;
        let base_hits = nonzero(&combo["baseHits"], 20.0);
        MeleeSpec { base_hits, tier_step: nonzero(&combo["tierStep"], base_hits), cap: nonzero(&combo["cap"], 220.0),
            base_multiplier: nonzero(&combo["baseMultiplier"], 1.0), recovery_per_second: num(&combo["recoveryPerSecond"]),
            tier_keys, segments: self.segments.iter().enumerate().map(|(i, segment)| MeleeSegment {
                fixed: segment.fixed, anim: segment.anim, charge_scaled: segment.charge, flight_scaled: segment.flight,
                hit: segment.hit.as_ref().map(|h| MeleeHit { id: i as i64, heavy: h.heavy,
                    combo_hits: h.combo_hits, consumes: h.consumes, phase: h.phase }),
            }).collect() }
    }

    pub fn component(&self, id: i64) -> Option<&(ReplayPart, Value)> {
        self.segments.get(id as usize)?.hit.as_ref()?.component.as_ref()
    }

    pub fn hit(&self, id: i64, types: &mut Types) -> HitSpec {
        let wave_id = self.segments.len() as i64;
        let h = if id == wave_id { &self.slam_wave.as_ref().unwrap().hit }
            else { self.segments[id as usize].hit.as_ref().unwrap() };
        let followup = self.slam_wave.as_ref().filter(|_| id != wave_id)
            .map(|w| (wave_id, w.delays.clone()));
        let pct = super::named(&h.pct).iter().map(|(name, v)| (types.id(name), *v)).collect();
        let target = h.damage_type.as_deref().filter(|t| !matches!(*t, "DT_PHYSICAL" | "DT_ANY")).map(|t| types.id(t));
        let extra_procs = rows(&h.procs).iter().filter_map(|v| super::weapon::proc_type(text(v)).map(|t| types.id(t))).collect();
        let native = h.component.is_some();
        HitSpec { detonate_status: h.heavy && self.detonate_status, uses_component: native, lands: h.lands, radial_followup: followup, atten: if native { 1.0 } else { h.atten }, slam: h.slam, combo_multiplier: h.combo_mult, pct,
            target: target.filter(|_| !native),
            crit_chance: h.crit.filter(|_| !native && self.crit != 0.0).map(|v| v / self.crit),
            crit_multiplier: h.crit_mult.filter(|_| !native && self.crit_mult != 0.0).map(|v| v / self.crit_mult),
            can_crit: h.can_crit, extra_procs, proc_atten: if native { 1.0 } else { h.proc_atten }, radial: h.radial, duplicate: None,
            throw: h.throw, bounce: h.bounce, no_co: h.no_co }
    }

    pub fn payload(&self, events: &[wfcore_lib::replay::MeleeEvent]) -> Value {
        let round = wfcore_lib::replay::round_decimal;
        let events: Vec<_> = events.iter().map(|event| json!({
            "time": round(event.time, 6), "kind": self.segments[event.id as usize].hit.as_ref().unwrap().kind,
            "combo": round(event.combo, 3), "comboBefore": round(event.before, 6),
            "comboRegenerated": round(event.regenerated, 6), "heavyMultiplier": event.multiplier,
        })).collect();
        let mut payload = json!({"route": self.route, "label": self.label, "combo": self.combo, "stance": self.stance, "events": events});
        if let Some(wave) = &self.slam_wave {
            payload["shockwave"] = json!({"centerHit": self.segments.iter().filter_map(|s| s.hit.as_ref()).any(|h| h.lands),
                "hitDelays": wave.delays.iter().map(|d| round(*d, 6)).collect::<Vec<_>>()});
        }
        payload
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampotes_checks_each_stage_against_the_target_surface() {
        let hit = Hit::new("slam", 0.0, &Value::Null);
        for (distance, stages) in [(0.0, [3, 0, 0, 0]), (4.0, [3, 1, 0, 0]), (8.0, [3, 3, 1, 0]),
            (12.0, [0, 1, 1, 1]), (16.0, [0, 0, 1, 1]), (21.25, [0, 0, 0, 1]), (21.251, [0; 4])] {
            let wave = SlamWave::sampotes(&hit, distance);
            let mut actual = [0; 4];
            for delay in wave.delays { actual[(delay / 0.3).round() as usize] += 1; }
            assert_eq!(actual, stages, "distance {distance}");
        }
    }

    #[test]
    fn glaive_components_require_the_same_projectile_and_attack_kind() {
        let weapon = json!({"heavyAttack":{"components":[
            {"source":"uncharged", "kind":"heavyRecall", "damage":{"types":{"DT_EXPLOSION":100}}},
            {"source":"charged", "kind":"projectileDirect", "damage":{"types":{"DT_IMPACT":24},"forcedProcs":["PT_KNOCKBACK"]}},
            {"source":"charged", "kind":"heavyRecall", "damage":{"types":{"DT_ELECTRICITY":1000}}}
        ]}});
        let charged = json!({"path":"charged"});
        let direct = glaive_damage(&weapon, &charged, "projectileDirect").unwrap();
        assert_eq!(direct["types"]["DT_IMPACT"], 24);
        assert!(direct.get("forcedProcs").is_none());
        assert_eq!(glaive_damage(&weapon, &charged, "heavyRecall").unwrap()["types"]["DT_ELECTRICITY"], 1000);
        assert!(glaive_damage(&weapon, &Value::Null, "projectileDirect").is_none());
    }
}
