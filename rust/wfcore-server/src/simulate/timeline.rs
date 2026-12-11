use super::{
    active_pool, arcane, arcane_status::{self, StatusArcane}, named, num, rows, text, truth, ST_STACK_NAMES, SimResult,
    events::Effects, melee::Schedule, request::Request, target::{Defenses, Target}, weapon::{self, Effect, Evolution, ReplayPart, Weapon},
};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use wfcore_lib::{
    fx::FxHashMap, mods::ModdedFields, pymath::psum, stackable,
    replay::{self, BurstSpec, CycleSpec, ObjectId, ReplayError, ReplayProvider, ReplayResult,
        ResolveInput, StackKey, StackValue, Stats, StatsLinks, TrajectoryInput, Types, ViewContext},
};

struct Packet {
    fields: ModdedFields,
    radial: bool,
    victim_crit: bool,
    delayed_event: bool,
    head_only: bool,
    body_only: bool,
    persist_after_kill: bool,
    impact_delay: f64,
    charge_before_fire: bool,
    native_cooldown: f64,
    contact_shiver: bool,
    shiver_scale: f64,
    shiver_fixed: Option<f64>,
    additional: Vec<ObjectId>,
    lingering: Option<(ObjectId, f64, f64)>,
    stackable: Option<stackable::Profile>,
    stackable_parts: Vec<(String, ObjectId)>,
    fixed_radial: bool,
    zymos_parent: bool,
    zymos_child: bool,
    requires_full_ammo: bool,
    mode: usize,
    cedo_glaive: bool,
}

impl Packet {
    fn new(fields: ModdedFields) -> Self {
        Self { fields, radial: false, victim_crit: false, delayed_event: false,
            head_only: false, body_only: false, persist_after_kill: false, impact_delay: 0.0,
            charge_before_fire: false, native_cooldown: 0.0, contact_shiver: false, shiver_scale: 1.0, shiver_fixed: None,
            additional: Vec::new(), lingering: None, stackable: None, stackable_parts: Vec::new(),
            fixed_radial: false, zymos_parent: false, zymos_child: false, requires_full_ammo: false,
            mode: 0, cedo_glaive: false }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum AttackVariant { Ordinary, Melee(i64), ChargedVolley(u64) }

type ViewKey = (usize, AttackVariant, bool, bool, bool, u64, u64, Vec<u64>);
type ViewIds = (ObjectId, Option<ObjectId>);

// The carrier copies the native upgrade buckets. Child creation queries the
// source again, including conditional upgrades that changed during the frame.
#[derive(Clone, Copy, Default)]
struct UpgradeBuckets {
    flat_base: f32,
    stacking: f32,
    flat: f32,
    product: Option<f32>,
    set: Option<f32>,
    set_base: Option<f32>,
}

impl UpgradeBuckets {
    fn query(mut self, terms: &[Effect], kind: &str, flat: f32) -> Self {
        for term in terms.iter().filter(|e| e.upgrade == kind) {
            let v = term.value as f32;
            match term.operation.as_str() {
                "ADD_BASE" => self.flat_base += v,
                "STACKING_MULTIPLY" => self.stacking += v,
                "MULTIPLY" => self.product = Some(self.product.unwrap_or(1.0) * v),
                "ADD" => self.flat += v,
                "SET" => self.set = Some(v),
                "SET_BASE" => self.set_base = Some(v),
                _ => {}
            }
        }
        self.flat += flat;
        self
    }

    fn get(self, base: f32) -> f32 {
        self.set.unwrap_or(((self.set_base.unwrap_or(base) + self.flat_base) * (1.0 + self.stacking)
            + self.flat) * self.product.unwrap_or(1.0))
    }
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct SporePacket {
    source: ObjectId,
    blast: bool,
    amount: u64,
    crit: u64,
    multiplier: u64,
    weight: u64,
}

#[derive(Default)]
struct Spores {
    carriers: Vec<(ObjectId, Vec<(i64, f64)>)>,
    terms: FxHashMap<ObjectId, Vec<Effect>>,
    packets: FxHashMap<(SporePacket, ObjectId, u64), ObjectId>,
    contacts: FxHashMap<ObjectId, SporePacket>,
}

#[derive(Default)]
struct Views {
    packets: Vec<Packet>,
    index: FxHashMap<ViewKey, ViewIds>,
}

impl Views {
    fn push(&mut self, packet: Packet) -> ObjectId {
        let id = self.packets.len();
        self.packets.push(packet);
        id
    }
}

struct Provider<'a> {
    weapon: &'a Weapon<'a>,
    evolution: &'a Evolution,
    effects: &'a Effects,
    schedule: Option<&'a Schedule>,
    duplicate: Option<(f64, f64)>,
    exact_co_count: bool,
    initial_magnetic_stacks: usize,
    beam_ramps: [replay::BeamRampSpec; 2],
    pellet_spool: Option<replay::PelletSpoolSpec>,
    onos_cost: Option<f64>,
    onos_crit_per_hit: f64,
    views: RefCell<Views>,
    spores: RefCell<Spores>,
}

impl Provider<'_> {
    fn view(&self, index: usize, variant: AttackVariant, last_round: bool, stacks: &[f64], heavy: bool, no_co: bool, live: f64, onos_hits: f64) -> SimResult<ViewIds> {
        let key = (index, variant, last_round, heavy, no_co, live.to_bits(), onos_hits.to_bits(),
            stacks.iter().map(|v| v.to_bits()).collect());
        let mut views = self.views.borrow_mut();
        if let Some(&hit) = views.index.get(&key) { return Ok(hit); }
        let last_magazine_round = last_round && !self.weapon.is_incarnon(index);
        let mode = &self.weapon.modes[index];
        // WFSim ab917a1745be 将镀层膛室击杀叠层和末连发基础多重分别结算。
        let original_multishot = (last_magazine_round && self.evolution.last_burst_multishot != 0.0)
            .then(|| weapon::nonzero(&mode["multishot"], 1.0));
        let mut effects = self.effects.static_terms.clone();
        if self.weapon.is_incarnon(index) && !self.evolution.form_effects.is_empty() {
            effects.extend_from_slice(&self.evolution.form_effects);
        }
        for (source, &stack) in self.effects.sources.iter().map(|e| &e.effects)
            .chain(self.effects.tier_terms.iter().map(|(_, _, terms)| terms)).zip(stacks) {
            if stack > 0.0 {
                effects.extend(source.iter().cloned().map(|mut effect| {
                    effect.value = if effect.operation == "MULTIPLY" {
                        1.0 + (effect.value - 1.0) * stack
                    } else {
                        effect.value * stack
                    };
                    if let Some(original) = original_multishot {
                        effect.use_original_galvanized_multishot_base(original);
                    }
                    effect
                }));
            }
        }
        if last_magazine_round {
            for (value, operation) in [(self.evolution.last_multishot, "ADD"),
                                      (self.evolution.last_burst_multishot, "ADD_BASE")] {
                if value != 0.0 { effects.push(Effect::last_multishot(value, operation)); }
            }
        }
        if no_co { effects.retain(|effect| effect.upgrade != "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE"); }
        let count = if self.exact_co_count { live } else { live.ceil() };
        if live != count {
            for effect in &mut effects {
                if matches!(effect.upgrade.as_str(), "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE" | "WEAPON_CRIT_CHANCE_IF_VICTIM_PROC_ACTIVE") {
                    effect.value = effect.value * live / count;
                }
            }
        }
        if onos_hits > 0.0 {
            for upgrade in ["WEAPON_CRIT_CHANCE", "WEAPON_CRIT_DAMAGE"] {
                effects.push(Effect::export(&json!({
                    "upgradeType": upgrade, "operation": "STACKING_MULTIPLY", "valuePerRank": onos_hits * self.onos_crit_per_hit
                }), "Onos Devastation Cascade"));
            }
        }
        let profile = self.weapon.profile(index);
        let component = match variant {
            AttackVariant::Melee(id) => self.schedule.and_then(|s| s.component(id)),
            _ => None,
        };
        let fields = if let AttackVariant::ChargedVolley(rounds) = variant {
            self.weapon.charged_volley(index, rounds, &effects, count)?
        } else if let Some((kind, damage)) = component {
            let prep = self.weapon.prepare_replay_part(index, *kind, || {
                let mut projected = mode.clone();
                projected["damage"] = damage.clone();
                projected
            })?;
            self.weapon.reduce_prepared(index, &prep, &effects, count, heavy, &[])
        } else if let Some(radial) = self.schedule.and_then(|schedule| schedule.slam_base.as_ref()) {
            let prep = self.weapon.prepare_replay_part(index, ReplayPart::Slam, || {
                let mut slam = mode.clone();
                let base = named(&mode["damage"]["types"]);
                // 径向基伤先取震地倍率，随后才加灵化固定基伤、应用物理与元素 MOD。
                let damage = if let Some(kind) = radial.damage_type.as_deref().filter(|t| !matches!(*t, "DT_PHYSICAL" | "DT_ANY")) {
                    json!({(kind): psum(base.iter().map(|(_, value)| *value)) * radial.scale})
                } else {
                    Value::Object(base.into_iter().map(|(kind, value)| (kind, json!(value * radial.scale))).collect())
                };
                slam["damage"]["types"] = damage;
                if let Some(chance) = radial.proc_chance {
                    slam["damage"]["procChance"] = json!(chance);
                }
                slam["damage"]["source"] = json!("RadialDamage");
                slam
            })?;
            self.weapon.reduce_prepared(index, &prep, &effects, count, heavy, &[])
        } else {
            self.weapon.reduce_mode(index, &effects, false, count, heavy, &[])?
        };
        let mut packet = Packet::new(fields);
        packet.mode = index;
        if index == 2 && self.onos_cost.is_some() {
            packet.requires_full_ammo = true;
            if !packet.fields.native_forced_procs.iter().any(|(kind, _)| kind == "DT_IMPACT") {
                packet.fields.native_forced_procs.push(("DT_IMPACT".into(), 1.0));
            }
        }
        packet.requires_full_ammo |= profile["battery"]["regenPerSecond"].is_number();
        packet.charge_before_fire = truth(&profile["charge"]["beforeFire"]);
        packet.native_cooldown = num(&mode["nativeFireCooldownSeconds"]);
        packet.zymos_parent = self.weapon.req.scenario.zymos_contact.is_some_and(|(n, _)| n > 0) && profile["childSpawnAudit"].is_object();
        let record = &profile["stackable"];
        if record.is_object() {
            let config = stackable_profile(record, packet.fields.magazine)?;
            let parts: &[(&str, ReplayPart)] = match config.kind {
                stackable::STUG => &[("embed", ReplayPart::StugEmbed), ("explosion", ReplayPart::StugExplosion),
                    ("child", ReplayPart::StugChild)],
                stackable::SIMULOR => &[("merge", ReplayPart::OrbMerge), ("explosion", ReplayPart::OrbExplosion),
                    ("singularity", ReplayPart::Singularity)],
                _ => &[("merge", ReplayPart::OrbMerge), ("explosion", ReplayPart::OrbExplosion)],
            };
            for &(name, kind) in parts {
                if record[name].is_object() {
                    let part = self.part(index, mode, &effects, &record[name], kind, count)?;
                    packet.stackable_parts.push((name.into(), views.push(part)));
                }
            }
            if config.kind == stackable::MQ {
                if let Some(part) = self.absorbed_orb(index, record)? {
                    packet.stackable_parts.push(("orbRadial".into(), views.push(part)));
                }
            }
            if truth(&record["chargedStacks"]) {
                packet.fields.ammo_cost *= config.initial_stack;
                packet.requires_full_ammo = true;
            }
            packet.stackable = Some(config);
        }
        let mut radials = Vec::new();
        if packet.stackable.is_none() && !truth(&profile["pureRadial"]) {
            for (ordinal, part) in rows(&profile["radials"]).iter().chain(profile.get("radial").filter(|p| p.is_object())).enumerate() {
                if num(&part["armingDistance"]) > self.weapon.req.scenario.distance.unwrap_or(f64::INFINITY) {
                    continue;
                }
                let mut radial = self.part(index, mode, &effects, part, ReplayPart::Radial(ordinal), count)?;
                if profile["chargeVolley"].is_object() && part["takes_multishot"] == true {
                    radial.fields.multishot = packet.fields.multishot;
                }
                radials.push(views.push(radial));
            }
        }
        if let Some(part) = profile.get("lingering").filter(|v| packet.stackable.is_none() && v.is_object()) {
            let field = self.part(index, mode, &effects, part, ReplayPart::Field, count)?;
            packet.lingering = Some((views.push(field), num(&part["tick_rate"]), num(&part["duration_seconds"])));
        }
        // 档案中的末端爆炸与变形主弹各自结算，但使用同一份暴击和触发面板基值。
        let cycle = self.weapon.incarnon;
        if self.weapon.is_incarnon(index) && radials.is_empty() {
            let ref_id = text(&cycle["referenceId"]);
            if matches!(ref_id, "burston_incarnon" | "burston_prime_incarnon") {
                radials.push(views.push(self.part(index, mode, &effects, &cycle["radial"], ReplayPart::Terminal, count)?));
            } else if matches!(ref_id, "vectis_incarnon" | "vectis_prime_incarnon") && cycle["radial"].is_object() {
                let mut part = self.part(index, mode, &effects, &cycle["radial"], ReplayPart::Terminal, count)?;
                part.head_only = true;
                radials.push(views.push(part));
            }
        }
        if let Some((damage, _radius, hold)) = self.evolution.miter_charge_aoe {
            if index == 0 && !self.weapon.is_incarnon(index) {
                packet.fields.charge_seconds += hold;
                let prep = self.weapon.prepare_replay_part(index, ReplayPart::MiterChargeAoe, || {
                    let mut miter = mode.clone();
                    miter["falloffRange"] = json!([0, 0]);
                    miter["falloffMinDamage"] = json!(1);
                    miter["damage"]["types"] = json!({"DT_EXPLOSION": damage});
                    miter["damage"]["forcedProcs"] = json!([]);
                    miter
                })?;
                let miter_effects: Vec<_> = effects.iter()
                    .filter(|e| e.upgrade != "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE")
                    .cloned().collect();
                let mut miter_fields = self.weapon.reduce_prepared(index, &prep, &miter_effects, 0.0, false, &[]);
                miter_fields.radial_only = true;
                miter_fields.weakpoint_damage_bonus = 0.0;
                miter_fields.weakpoint_crit_chance_bonus = wfcore_lib::mods::Num::F(0.0);
                miter_fields.weakpoint_crit_chance_relative = wfcore_lib::mods::Num::F(0.0);
                miter_fields.bodyshot_crit_multiplier = 1.0;
                miter_fields.headshot_bonus_multiplier = 1.0;
                let mut miter_packet = Packet::new(miter_fields);
                miter_packet.mode = index;
                miter_packet.radial = true;
                radials.push(views.push(miter_packet));
            }
        }
        if heavy && self.schedule.is_some_and(|s| s.slam_wave.is_some()) {
            let prep = self.weapon.prepare_replay_part(index, ReplayPart::SlamWave, || {
                let mut wave = mode.clone();
                wave["damage"] = json!({"types":{"DT_EXPLOSION":600.0}, "source":"RadialDamage",
                    "critChance":0.30, "critMultiplier":3.0, "procChance":0.28});
                wave
            })?;
            let fields = self.weapon.reduce_prepared(index, &prep, &effects, count, heavy, &[]);
            let mut wave = Packet::new(fields);
            wave.radial = true;
            wave.delayed_event = true;
            radials.push(views.push(wave));
        }
        let radial = radials.first().copied();
        if let Some(id) = radial { views.packets[id].additional.extend(radials.into_iter().skip(1)); }
        let result = (views.push(packet), radial);
        if views.packets[result.0].zymos_parent {
            effects.retain(|e| e.classify(0, self.weapon.req, false).status == 0);
            self.spores.borrow_mut().terms.insert(result.0, effects);
        }
        views.index.insert(key, result);
        Ok(result)
    }

    fn spore_source(&self, stacks: replay::SourceStacks) -> ReplayResult<ObjectId> {
        self.resolve(ResolveInput { form: "selected", stacks, live_types: None, last_round: false,
            melee_component: None }).map(|(object, _)| object)
    }

    fn spore_packet(&self, spec: SporePacket, co_source: ObjectId, live: f64) -> ReplayResult<ObjectId> {
        let mut spores = self.spores.borrow_mut();
        let key = (spec, co_source, live.to_bits());
        if let Some(&id) = spores.packets.get(&key) { return Ok(id); }
        let co = "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE";
        let mut terms: Vec<_> = spores.terms[&spec.source].iter().filter(|e|
            !matches!(e.upgrade.as_str(), "WEAPON_CRIT_CHANCE" | "WEAPON_CRIT_DAMAGE" | "WEAPON_FIRE_ITERATIONS"
                | "WEAPON_DAMAGE_AMOUNT" | "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE") &&
            !(spec.blast && e.upgrade == "RUNTIME_COLD_STACK_DAMAGE")).cloned().collect();
        if !spec.blast {
            terms.extend(spores.terms[&co_source].iter().filter(|e| e.upgrade == co).cloned());
        }
        let amount = f64::from_bits(spec.amount);
        let mut mode = self.weapon.modes[0].clone();
        mode["multishot"] = json!(1);
        mode["damage"] = if spec.blast {
            json!({"types":{"DT_POISON":amount}, "source":"ExplosiveAttack", "procChance":0.30000001})
        } else {
            json!({"types":{"DT_PUNCTURE":amount * 0.5, "DT_SLASH":amount * 0.5},
                "source":"AttackData", "procChance":0, "forcedProcs":["PT_KNOCKBACK"]})
        };
        let forced_cold = terms.iter().filter(|e| e.upgrade == "RUNTIME_COLD_STACK_DAMAGE")
            .filter_map(|e| e.runtime_chance).fold(0.0_f64, f64::max);
        if forced_cold > 0.0 {
            for term in terms.iter_mut().filter(|e| e.upgrade == "RUNTIME_COLD_STACK_DAMAGE") {
                term.clear_runtime_chance();
            }
        }
        let mut fields = self.weapon.reduce(0, &mode, &Value::Null, &terms, false, live, true, false, &[])
            .map_err(ReplayError::Unsupported)?;
        fields.crit_chance = wfcore_lib::mods::Num::F(f64::from_bits(spec.crit));
        fields.base_crit_chance = wfcore_lib::mods::Num::F(0.05);
        fields.crit_multiplier = f64::from_bits(spec.multiplier);
        fields.radial_only = true;
        fields.weakpoint_damage_bonus = 0.0;
        fields.weakpoint_crit_chance_bonus = wfcore_lib::mods::Num::F(0.0);
        fields.weakpoint_crit_chance_relative = wfcore_lib::mods::Num::F(0.0);
        fields.headshot_bonus_multiplier = 1.0;
        fields.multishot = f64::from_bits(spec.weight);
        let mut packet = Packet::new(fields);
        packet.radial = true;
        packet.delayed_event = true;
        packet.zymos_child = true;
        packet.victim_crit = spec.blast;
        packet.contact_shiver = !spec.blast;
        packet.shiver_fixed = (forced_cold > 0.0).then_some(forced_cold);
        let id = self.views.borrow_mut().push(packet);
        spores.packets.insert(key, id);
        if !spec.blast && (terms.iter().any(|e| e.upgrade == co) ||
            self.effects.sources.iter().any(|s| s.effects.iter().any(|e| e.upgrade == co))) {
            spores.contacts.insert(id, spec);
        }
        Ok(id)
    }

    fn absorbed_orb(&self, index: usize, record: &Value) -> SimResult<Option<Packet>> {
        let Some(multiplier) = self.effects.mq_augment_rank.and_then(|rank| record["orbMultipliers"][rank].as_f64())
            else { return Ok(None); };
        let Some(vector) = self.weapon.req.scenario.state.and_then(|s| s.get("orbAbsorbedDamageTypes"))
            else { return Ok(None); };
        let mut mode = self.weapon.modes[index].clone();
        mode["multishot"] = json!(1);
        mode["damage"] = json!({"types": vector, "source":"RadialDamage", "critChance":0, "critMultiplier":1,
            "procChance":0, "forcedProcs":[]});
        let mut fields = self.weapon.reduce(index, &mode, &Value::Null, &[], false, 0.0, true, false, &[])?;
        // Absorbed damage already has its final types, including any individual base elements.
        let mut damage = named(vector);
        damage.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        fields.damage_types.0 = damage.into_iter().map(|(kind, v)| (wfcore_lib::mods::intern(&kind), v * multiplier)).collect();
        fields.dot_base_damage = 0.0;
        let mut packet = Packet::new(fields);
        packet.mode = index;
        packet.radial = true;
        packet.fixed_radial = true;
        Ok(Some(packet))
    }

    fn part(&self, index: usize, source: &Value, effects: &[Effect],
            part: &Value, kind: ReplayPart, status_count: f64) -> SimResult<Packet> {
        let stug = matches!(kind, ReplayPart::StugEmbed | ReplayPart::StugExplosion | ReplayPart::StugChild);
        let stackable = stug || matches!(kind, ReplayPart::OrbMerge | ReplayPart::OrbExplosion | ReplayPart::Singularity);
        let prep = self.weapon.prepare_replay_part(index, kind, || {
            let mut mode = source.clone();
            if stackable {
                mode["multishot"] = json!(1.0);
                mode["chargeDamageMultiplier"] = Value::Null;
            }
            let damage = &mut mode["damage"];
            damage["types"] = Value::Object(named(&part["damage"]).into_iter()
                .map(|(name, amount)| (damage_type(&name).to_owned(), json!(amount))).collect());
            damage["forcedProcs"] = part["forcedProcs"].as_array().map_or_else(|| json!([]), |v| json!(v));
            if kind != ReplayPart::Terminal {
                for (field, key) in [("critChance", "crit_chance"), ("critMultiplier", "crit_multiplier")] {
                    if !part[key].is_null() { damage[field] = part[key].clone(); }
                }
                if let Some(chance) = part["status_chance"].as_f64() {
                    damage["procChance"] = json!(chance * source["multishot"].as_f64().unwrap_or(1.0));
                }
                if stackable {
                    damage["critChance"] = part["critChance"].clone();
                    damage["critMultiplier"] = part["critMultiplier"].clone();
                    damage["procChance"] = part["statusChance"].clone();
                }
                if rows(&part["forced_procs"]).contains(&json!("electricity")) {
                    damage["forcedProcs"].as_array_mut().unwrap().push(json!("PT_ELECTROCUTION"));
                }
                if rows(&part["forced_procs"]).contains(&json!("cold")) {
                    damage["forcedProcs"].as_array_mut().unwrap().push(json!("PT_CHILLED"));
                }
                mode["falloffRange"] = json!([0, 0]);
                mode["falloffMinDamage"] = json!(1);
            }
            mode
        })?;
        let filtered;
        let effects = if kind == ReplayPart::Field {
            filtered = effects.iter().filter(|effect| {
                !(effect.upgrade == "WEAPON_DAMAGE_AMOUNT" && effect.operation == "ADD_BASE")
            }).cloned().collect::<Vec<_>>();
            &filtered
        } else { effects };
        // The fallback terminal burst uses its zero-status launch snapshot.
        let status_count = if kind != ReplayPart::Terminal
            && (part["takes_condition_overload"] == true || (stackable && part["takesConditionOverload"] == true)) {
            status_count
        } else { 0.0 };
        let mut fields = self.weapon.reduce_prepared(index, &prep, effects, status_count, false, &[]);
        if part["takes_multishot"] == false || kind == ReplayPart::Terminal { fields.multishot = 1.0; }
        if let Some(count) = part["count"].as_f64().filter(|v| *v != 0.0) { fields.multishot *= count; }
        fields.weakpoint_damage_bonus = 0.0;
        let stug_explosion = kind == ReplayPart::StugExplosion;
        if !stug_explosion {
            fields.weakpoint_crit_chance_bonus = wfcore_lib::mods::Num::F(0.0);
            fields.weakpoint_crit_chance_relative = wfcore_lib::mods::Num::F(0.0);
            fields.headshot_bonus_multiplier = 1.0;
        }
        if stackable {
            fields.multishot = 1.0;
            fields.area_direct = stug_explosion;
            fields.radial_only = !stug_explosion;
            fields.stackable_hit_event = stug;
            if stug && kind != ReplayPart::StugChild {
                fields.stack_native_fraction = fields.native_base_fraction;
            }
        }
        if kind == ReplayPart::Singularity {
            fields.crit_chance = wfcore_lib::mods::Num::F(0.0);
            fields.crit_multiplier = 1.0;
            fields.noncrit_damage_multiplier = 1.0;
        }
        let mut packet = Packet::new(fields);
        packet.mode = index;
        packet.cedo_glaive = matches!(kind, ReplayPart::Radial(_))
            && part["nativeField"] == "ExplosiveAttack" && cedo_alt(self.weapon, index);
        packet.radial = !stug_explosion;
        packet.victim_crit = truth(&part["takes_victim_crit"]);
        packet.head_only = truth(&part["headOnly"]);
        packet.body_only = truth(&part["bodyOnly"]);
        packet.persist_after_kill = truth(&part["persistAfterKill"]);
        packet.impact_delay = num(&part["impact_delay_seconds"]);
        packet.contact_shiver = truth(&part["takes_victim_stack_damage"]);
        packet.shiver_scale = part["coProfile"]["baseFraction"].as_f64().unwrap_or(1.0);
        packet.delayed_event = self.audited(part);
        Ok(packet)
    }

    fn zenistar_disc(&self, req: &Request<'_>) -> SimResult<Option<replay::ZenistarDiscSpec>> {
        let route = req.scenario.state.and_then(|state| state.get("meleeRoute")).and_then(Value::as_str);
        if self.weapon.path != super::request::ZENISTAR || req.mode != 0
            || !matches!(route, None | Some("disc")) || self.schedule.is_none() {
            return Ok(None);
        }
        let defs = [
            (ReplayPart::DiscImpact, "impact", 75.0, 0.15),
            (ReplayPart::DiscBlast, "heat", 350.0, 0.15),
            (ReplayPart::DiscAura, "heat", 50.0, 0.50),
        ];
        let mut ids = Vec::with_capacity(defs.len());
        for (kind, element, amount, status) in defs {
            let damage = Map::from_iter([(element.to_owned(), json!(amount))]);
            let part = json!({"damage": damage, "crit_chance": 0.1, "crit_multiplier": 2.0,
                "status_chance": status, "takes_multishot": false});
            let mut packet = self.part(0, &self.weapon.modes[0], &self.effects.static_terms, &part, kind, 0.0)?;
            if kind == ReplayPart::DiscImpact { packet.radial = false; }
            ids.push(self.views.borrow_mut().push(packet));
        }
        let distance = req.scenario.state.and_then(|state| state.get("meleeTargetDistance"))
            .and_then(Value::as_f64).or(req.scenario.distance).unwrap_or(0.0);
        Ok(Some(replay::ZenistarDiscSpec {
            impact: ids[0], blast: ids[1], aura: ids[2], wait_only: req.scenario.heavy,
            target_in_range: distance <= 9.0, duration_per_combo: 10.0, windup: 0.7,
            base_attack_speed: 5.0 / 6.0, deployed_speed_bonus: 0.50,
        }))
    }

    fn audited(&self, part: &Value) -> bool {
        let audit = &self.weapon.data.mechanics["damage-event-producers"];
        let producers = &audit["delayedRadialProducers"][text(&part["nativeSource"])];
        let delay = part["native_event_delay_seconds"].as_f64().or_else(|| part["impact_delay_seconds"].as_f64());
        !truth(&part["headOnly"]) && !truth(&part["bodyOnly"]) && rows(producers).iter().any(|row| {
            let range = rows(&row["nativeDelayRange"]);
            row["nativeField"] == part["nativeField"] && row["nativeRoute"] == part["nativeRoute"]
                && truth(&row["genericHit"]) && truth(&row["genericCriticalHit"])
                && range.len() == 2 && delay.is_some_and(|v| (num(&range[0])..=num(&range[1])).contains(&v))
        })
    }
}

fn stackable_profile(record: &Value, magazine: f64) -> SimResult<stackable::Profile> {
    let max_stack = num(&record["maxStack"]);
    let embed_seconds = num(&record["embedSeconds"]);
    let embed_interval = num(&record["embedInterval"]);
    let kind = match text(&record["kind"]) {
        "stug" if embed_seconds > 0.0 && embed_interval > 0.0 && record["embed"].is_object() => stackable::STUG,
        "simulor" if num(&record["singularity"]["interval"]) > 0.0 => stackable::SIMULOR,
        "mq" => stackable::MQ,
        _ => return Err("未知或不完整的叠层弹体档案".into()),
    };
    if max_stack < 1.0 || !record["explosion"].is_object() || (kind != stackable::STUG &&
        (!record["merge"].is_object() || num(&record["maxLife"]) <= 0.0 || num(&record["stackedLife"]) <= 0.0)) {
        return Err("叠层弹体档案缺少伤害部件或有效计时".into());
    }
    let initial_stack = if truth(&record["chargedStacks"]) {
        magazine.clamp(1.0, max_stack)
    } else { num(&record["initialStack"]) };
    Ok(stackable::Profile {
        kind, max_stack, initial_stack, embed_seconds, embed_interval,
        max_life: num(&record["maxLife"]), reset_life: truth(&record["resetLifeOnStack"]),
        stacked_life: num(&record["stackedLife"]), merge_low: num(&record["mergeDamage"][0]), merge_high: num(&record["mergeDamage"][1]),
        merge_native: psum(named(&record["merge"]["damage"]).into_iter().map(|(_, v)| v)),
        attach_at_stack: num(&record["attachAtStack"]), singularity_interval: num(&record["singularity"]["interval"]), child: record["child"].is_object(),
        child_max: num(&record["childMaxCount"]), child_min: num(&record["childMinCount"]),
        child_life: num(&record["childLife"]), child_bounces: num(&record["childBounceCount"]),
        child_death_multiplier: num(&record["childDeathMultiplier"]),
        child_active_limit: num(&record["childActiveLimit"]),
    })
}

fn cedo_alt(weapon: &Weapon<'_>, index: usize) -> bool {
    index == 1 && matches!(text(&weapon.req.weapon["nameEn"]), "Cedo" | "Cedo Prime")
}

fn damage_type(value: &str) -> &str {
    match value {
        "impact" => "DT_IMPACT", "puncture" => "DT_PUNCTURE", "slash" => "DT_SLASH",
        "heat" => "DT_FIRE", "cold" => "DT_FREEZE", "electric" | "electricity" => "DT_ELECTRICITY",
        "toxin" => "DT_POISON", "blast" => "DT_EXPLOSION", "gas" => "DT_GAS",
        "radiation" => "DT_RADIATION", "viral" => "DT_VIRAL", "magnetic" => "DT_MAGNETIC",
        "corrosive" => "DT_CORROSIVE", "void" => "DT_VOID", "tau" => "DT_SENTIENT",
        "bind" => "DT_TAU_IMPACT", "marrow" => "DT_TAU_PUNCTURE", "rend" => "DT_TAU_SLASH", other => other,
    }
}

impl ReplayProvider for Provider<'_> {
    fn check_signals(&self) -> ReplayResult<()> {
        self.weapon.req.budget.check().map_err(ReplayError::Runaway)
    }

    fn resolve(&self, input: ResolveInput) -> ReplayResult<ViewIds> {
        let mut index = if input.form == "base" || self.schedule.is_some() { 0 } else { self.weapon.req.mode };
        let mut stacks = vec![0.0; self.effects.sources.len() + self.effects.tier_terms.len()];
        let mut heavy = false;
        let mut no_co = false;
        let mut hits = 0.0;
        let mut rounds = 1.0;
        for (key, value) in input.stacks {
            match (key, value) {
                (StackKey::Object(id), StackValue::Float(value)) => {
                    if let Some(slot) = stacks.get_mut(id) { *slot = value; }
                }
                (StackKey::Named("__chargeVolleyRounds"), StackValue::Float(v)) => rounds = v,
                (StackKey::Named("__heavy"), StackValue::Flag(v)) => heavy = v,
                (StackKey::Named("__noCO"), StackValue::Flag(v)) => no_co = v,
                (StackKey::Named("__onosPower"), StackValue::Flag(true)) if input.form != "base" && self.onos_cost.is_some() => index = 2,
                (StackKey::Named("__onosHits"), StackValue::Float(v)) if self.onos_crit_per_hit > 0.0 => hits = v,
                _ => {}
            }
        }
        let hits = if index == 2 { hits } else { 0.0 };
        let variant = if let Some(id) = input.melee_component { AttackVariant::Melee(id) }
            else if rounds > 1.0 { AttackVariant::ChargedVolley(rounds as u64) } else { AttackVariant::Ordinary };
        self.view(index, variant, input.last_round, &stacks, heavy, no_co, input.live_types.unwrap_or(0.0), hits)
            .map_err(ReplayError::Unsupported)
    }

    fn supports_co_variants(&self) -> bool { false }

    fn sequential_gun_hits(&self) -> bool { true }

    fn initial_magnetic_stacks(&self) -> usize { self.initial_magnetic_stacks }

    fn beam_ramp(&self, form: &str) -> Option<replay::BeamRampSpec> {
        Some(self.beam_ramps[usize::from(form != "base")])
    }

    fn pellet_spool(&self) -> Option<replay::PelletSpoolSpec> { self.pellet_spool }

    fn melee_starting_tier(&self) -> u64 { self.weapon.req.scenario.combo }

    fn onos_release_cost(&self) -> Option<f64> { self.onos_cost }

    fn native_radial_groups(&self) -> bool { true }

    fn elemental_ammo(&self, types: &mut Types) -> (Option<(replay::D, f64)>, Option<(replay::D, f64)>) {
        let scenario = &self.weapon.req.scenario;
        let supplied = scenario.elemental_ammo.extra_hit.map(|(kind, share)| (types.id(kind), share));
        let on_reload = scenario.perfect_reload.then(|| (types.id("DT_FIRE"), 0.25));
        (supplied, on_reload)
    }

    fn hit_spec(&self, id: i64, types: &mut Types) -> ReplayResult<replay::HitSpec> {
        let mut hit = self.schedule.expect("命中必有近战路线").hit(id, types);
        if hit.can_crit { hit.duplicate = self.duplicate; }
        Ok(hit)
    }

    fn stats(&self, object: ObjectId, ctx: &mut ViewContext<'_>) -> ReplayResult<Stats> {
        let views = self.views.borrow();
        let packet = &views.packets[object];
        let mut core = weapon::core(&packet.fields, ctx.types, ctx.target_faction, ctx.faction_bracket);
        if packet.radial { core.radial_only = true; }
        let mut stats = weapon::replay_stats(&packet.fields, core);
        stats.obj = object;
        stats.fixed_radial = packet.fixed_radial;
        stats.zymos = packet.zymos_parent.then_some((1.1, 1.0 / 60.0));
        stats.snapshot_enervate = packet.zymos_child;
        stats.radial_victim_crit = packet.victim_crit;
        stats.delayed_radial_hit_event = packet.delayed_event;
        stats.head_only = packet.head_only;
        stats.body_only = packet.body_only;
        stats.persist_after_kill = packet.persist_after_kill;
        stats.impact_delay = packet.impact_delay;
        stats.charge_before_fire = packet.charge_before_fire;
        stats.charge_volley = !packet.radial && self.weapon.profile(packet.mode)["chargeVolley"]["policy"] == "full-magazine";
        stats.native_fire_cooldown = packet.native_cooldown;
        stats.contact_shiver = packet.contact_shiver;
        stats.contact_shiver_fixed = packet.shiver_fixed;
        stats.contact_shiver_scale = packet.shiver_scale;
        stats.charge_pool_cost = if packet.mode == 2 { self.onos_cost.unwrap_or(1.0) } else { 1.0 };
        stats.cedo_glaive = packet.cedo_glaive;
        if self.weapon.path == super::request::BUZLOK && packet.mode == 0 {
            stats.scoped_hit_probability = packet.fields.hit_probability;
        }
        stats.status_group = Some(packet.mode);
        stats.requires_full_ammo = packet.requires_full_ammo;
        Ok(stats)
    }

    fn zymos_carrier(&self, _: ObjectId, stacks: replay::SourceStacks, weights: Vec<(i64, f64)>) -> ReplayResult<ObjectId> {
        let source = self.spore_source(stacks)?;
        let mut spores = self.spores.borrow_mut();
        let id = spores.carriers.len();
        spores.carriers.push((source, weights));
        Ok(id)
    }

    fn zymos_children_bounded(&self, _: ObjectId, snapshot: ObjectId, stacks: replay::SourceStacks, parent: f64,
        later: Vec<(i64, f64)>, remaining: usize) -> ReplayResult<Vec<(ObjectId, ObjectId, f64)>> {
        let (contacts, arrival) = self.weapon.req.scenario.zymos_contact.unwrap();
        if contacts == 0 { return Ok(Vec::new()); }
        let source = self.spore_source(stacks)?;
        let spores = self.spores.borrow();
        let (carrier, first) = &spores.carriers[snapshot];
        let original = &spores.terms[carrier];
        let current = &spores.terms[&source];
        let profile = self.weapon.profile(0);
        let declared = &profile["childSpawnAudit"]["childDeclarations"];
        let fire_count = self.views.borrow().packets[*carrier].fields.multishot as f32;
        let base = UpgradeBuckets::default().query(original, "WEAPON_DAMAGE_AMOUNT", 0.0).get(num(&profile["directTotal"]) as f32);
        let cc = UpgradeBuckets::default().query(original, "WEAPON_CRIT_CHANCE", 0.0);
        let cd = UpgradeBuckets::default().query(original, "WEAPON_CRIT_DAMAGE", 0.0)
            .query(current, "WEAPON_CRIT_DAMAGE", 0.0).get(num(&declared["criticalMultiplier"]) as f32) as f64;
        let cd = cd + psum(current.iter().filter(|e| e.upgrade == "RUNTIME_FINAL_CRIT_DAMAGE").map(|e| e.value));
        if !fire_count.is_finite() || !base.is_finite() || !cd.is_finite() {
            return Err(ReplayError::Unsupported("Zymos source values must be finite".into()));
        }
        let fraction = fire_count.fract();
        let counts = [(fire_count.floor(), 1.0 - fraction as f64), (fire_count.ceil(), fraction as f64)];
        let groups = counts.iter().filter(|(_, w)| *w > 0.0).count();
        let total = parent.ceil() * groups as f64 * first.len() as f64 * later.len() as f64 * contacts as f64;
        if !total.is_finite() || total > remaining as f64 {
            return Err(ReplayError::Runaway("Zymos contact count exceeds replay limit".into()));
        }
        let mut cohorts = Vec::new();
        for &(n, first_weight) in first {
            for &(m, later_weight) in &later {
                let mut retained = cc;
                retained.flat += (n as f64 * 0.1) as f32;
                let crit = retained.query(current, "WEAPON_CRIT_CHANCE", (m as f64 * 0.1) as f32).get(num(&declared["criticalChance"]) as f32);
                for (count, weight) in counts.into_iter().filter(|(_, w)| *w > 0.0) {
                    let amount = (base * count).trunc().max(0.0);
                    if !crit.is_finite() || !amount.is_finite() {
                        return Err(ReplayError::Unsupported("Zymos child packet exceeds native float range".into()));
                    }
                    cohorts.push((crit as f64, amount as f64, weight * first_weight * later_weight));
                }
            }
        }
        drop(spores);
        let mut children = Vec::with_capacity(total as usize);
        for (crit, amount, weight) in cohorts {
            for i in 0..parent.ceil() as usize {
                if i % 128 == 0 { self.check_signals()?; }
                let spec = SporePacket { source, blast: false, amount: amount.to_bits(), crit: crit.to_bits(),
                    multiplier: cd.to_bits(), weight: (weight * (parent - i as f64).min(1.0)).to_bits() };
                let contact = self.spore_packet(spec, source, 0.0)?;
                let blast = self.spore_packet(SporePacket { blast: true, amount: num(&declared["attack"]["Amount"]).to_bits(), ..spec }, source, 0.0)?;
                children.extend(std::iter::repeat_n((contact, blast, arrival), contacts));
            }
        }
        Ok(children)
    }

    fn refresh_hook(&self, object: ObjectId, _: bool) -> ReplayResult<Option<ObjectId>> {
        Ok(self.spores.borrow().contacts.contains_key(&object).then_some(object))
    }

    fn refresh(&self, hook: ObjectId, stacks: replay::SourceStacks, live: f64, _: Option<bool>) -> ReplayResult<ObjectId> {
        let spec = self.spores.borrow().contacts[&hook];
        let source = self.spore_source(stacks)?;
        self.spore_packet(spec, source, live)
    }

    fn stats_links(&self, object: ObjectId) -> ReplayResult<StatsLinks> {
        let views = self.views.borrow();
        let packet = &views.packets[object];
        let stackable = packet.stackable.as_ref().map(|_| (object, packet.stackable_parts.clone()));
        Ok(StatsLinks { additional: packet.additional.clone(), lingering: packet.lingering, stackable, ..StatsLinks::default() })
    }

    fn stackable_profile(&self, object: ObjectId) -> ReplayResult<stackable::Profile> {
        self.views.borrow().packets[object].stackable.clone()
            .ok_or_else(|| ReplayError::Unsupported("叠层弹体属性没有绑定档案".into()))
    }
}

fn burst(weapon: &Weapon<'_>, index: usize, profile: &Value) -> Option<BurstSpec> {
    let native = weapon.mode_profile("burst-profiles", index);
    let record = if profile["burst"].is_object() { &profile["burst"] } else { native };
    if record.is_object() {
        return Some((truth(&record["remainingClip"]), record["count"].as_i64().unwrap_or(0),
            num(&record["delay_seconds"]), truth(&record["ignoreFireRate"])));
    }
    let mode = &weapon.modes[index];
    if mode["trigger"] == "/Lotus/Language/Menu/Loadout_TriggerSemiAutoFireOnUp" && num(&mode["fireRate"]) > 0.0 {
        Some((false, 2, 1.0 / num(&mode["fireRate"]), false))
    } else { None }
}

fn floor(profile: &Value, co: &Value) -> f64 {
    let source = if truth(&profile["source"]) { text(&profile["source"]) } else { text(&co["source"]) };
    let name = source.rsplit('/').next().unwrap_or("").trim_end_matches(".yaml");
    match name {
        "amprex" | "cycron" | "glaxion_vandal" | "kuva_nukor" | "nukor" | "tenet_cycron" |
        "quanta" | "quanta_vandal" | "tenet_quanta" => 0.30,
        "convectrix" => 0.60, "convectrix_alt" => 0.80, "embolist" => 0.45,
        "flux_rifle" | "spectra" | "spectra_vandal" => 0.25,
        "ignis" | "ignis_wraith" => 0.35, "phage" => 0.70,
        "phantasma" | "phantasma_prime" => 0.15, _ => 0.20,
    }
}

fn calibrated_beam(weapon: &Weapon<'_>, index: usize) -> replay::BeamRampSpec {
    let name = text(&weapon.req.weapon["nameEn"]);
    let co = &weapon.reference["coProfiles"][weapon.path][index.to_string()];
    let mut spec = replay::BeamRampSpec { floor: floor(weapon.profile(index), co),
        rise: 0.6, hold: 0.8, decay: 1.2, per_target: true };
    match name {
        "Phantasma" | "Phantasma Prime" => spec.floor = 0.15,
        "Amprex" | "Ignis" | "Ignis Wraith" | "Nukor" | "Kuva Nukor" | "Glaxion"
        | "Glaxion Vandal" | "Tenet Glaxion" | "Cycron" | "Tenet Cycron" | "Spectra"
        | "Spectra Vandal" | "Quanta" | "Quanta Vandal" | "Ocucor" => spec.floor = 0.2,
        "Furis" | "MK1-Furis" if index != 0 => spec.floor = 1.0,
        "Convectrix" => spec.floor = if index == 0 { 0.6 } else { 0.8 },
        "Embolist" => spec.floor = 0.3,
        "Phage" => spec.floor = 0.7,
        "Basmu" if index != 0 => { spec.rise = 0.5; spec.decay = 1.0; }
        "Panthera" | "Panthera Prime" if index != 0 => {
            spec.floor = 0.1; spec.rise = 0.8; spec.hold = 0.0; spec.decay = 0.0;
            spec.per_target = false;
        }
        "Tenet Quanta" => {
            spec.floor = 0.5; spec.rise = 1.0; spec.hold = 2.0; spec.decay = 2.0;
        }
        "Tazicor" => spec.per_target = false,
        _ => {}
    }
    spec
}

// 参数来自 WFSim 4c2346b2 的四个弹丸起转档案。冻结导出保存的是单弹丸面板。
fn pellet_spool(weapon: &Weapon<'_>, mode: usize) -> Option<replay::PelletSpoolSpec> {
    if mode != 0 { return None; }
    use replay::RateSpoolSpec::{Native, Reference};
    let native = |maximum, source_rpm| Native { start: 0.2, end: 1.0, maximum,
        source_rpm, source_rate: num(&weapon.modes[0]["fireRate"]) };
    let (maximum, spindown, cadence) = match weapon.path {
        "/Lotus/Weapons/Grineer/KuvaLich/LongGuns/Kohm/KuvaKohm" =>
            (12, 2.0, Reference { start: 0.2, end: 1.0, over: 4.0 }),
        "/Lotus/Weapons/Grineer/LongGuns/GrnSpark/GrnSparkRifle" => (12, 1.5, native(8, 220.0)),
        "/Lotus/Weapons/Grineer/Pistols/GrnKohmPistol/GrnKohmPistol" => (5, 2.0, native(5, 300.0)),
        "/Lotus/Weapons/Grineer/Pistols/GrnDWUniques/GrnTwinKohmaks" => (5, 2.0, native(20, 400.0)),
        _ => return None,
    };
    Some(replay::PelletSpoolSpec { maximum, initial: 1, ammo_divisor: 3, spindown, cadence })
}

pub(super) fn calculate(weapon: &Weapon<'_>, evolution: &Evolution, fields: &ModdedFields,
                         req: &Request<'_>, target: &Target<'_>, level: u64, steel: bool, enhancements: &Value,
                         effects: &Effects, schedule: Option<&Schedule>, arcanes: &arcane::Equipped<'_>,
                         status_rate: f64, damage_rate: f64) -> SimResult<Value> {
    let defenses = target.defenses(level, steel, req.strip, 0.0, enhancements);
    replay_window(weapon, evolution, fields, req, target, level, steel, enhancements, &defenses, None,
        effects, schedule, arcanes, status_rate, damage_rate, Output::Timeline, 16).map(ReplayOutput::details)
}

#[derive(Clone, Copy)]
pub(super) enum Output { Timeline, Kpm, Dps, LifeCurve }

pub(super) enum ReplayOutput { Details(Value), Score(f64) }

impl ReplayOutput {
    pub fn details(self) -> Value {
        match self { Self::Details(value) => value, Self::Score(_) => unreachable!("replay requested details") }
    }

    pub fn from_score(score: f64) -> Self { Self::Score(if score.is_finite() { score } else { 0.0 }) }

    pub fn score(self) -> f64 {
        match self { Self::Score(value) => value, Self::Details(_) => unreachable!("replay requested a score") }
    }
}

pub(super) fn replay_window(weapon: &Weapon<'_>, evolution: &Evolution, fields: &ModdedFields,
    req: &Request<'_>, target: &Target<'_>, level: u64, steel: bool, enhancements: &Value,
    defenses: &Defenses, health_scale: Option<f64>, effects: &Effects, schedule: Option<&Schedule>,
    arcanes: &arcane::Equipped<'_>, status_rate: f64, damage_rate: f64, output: Output,
    kill_branches: usize) -> SimResult<ReplayOutput> {
    let score_only = matches!(output, Output::Kpm | Output::Dps);
    let mut full = defenses.full;
    full[2] *= match health_scale {
        Some(scale) if scale.is_finite() => scale,
        Some(_) => 1.0,
        None => enhancements["healthScale"].as_f64().unwrap_or(1.0),
    };
    let ehp = psum(full);
    let profile = weapon.profile(req.mode);
    let base_profile = weapon.profile(0);
    let is_incarnon = weapon.is_incarnon(req.mode);
    let cycle = if req.scenario.cycle && is_incarnon && truth(weapon.incarnon) {
        let v = weapon.incarnon;
        Some(CycleSpec {
            hits: num(&v["hits"]), enter: num(&v["enterSeconds"]), exit: num(&v["exitSeconds"]), pool: num(&v["pool"]),
            charge_on: match text(&v["chargeOn"]) {
                "kills" => 2, "direct_hits" => 1, _ if req.scenario.gauge_heads => 1, _ => 0,
            },
            kill_charged: truth(&v["killCharged"]), charge_before_fire: truth(&v["chargeBeforeFire"]),
            damage_scale: v["damageScale"].as_f64().unwrap_or(1.0), source_mode_charge: truth(&v["sourceModeKillChargeTrue"]),
        })
    } else {
        let record = weapon.mechanics("kill-charge-profiles");
        (record["altMode"] == req.mode && record["primaryMode"] == 0 && !is_incarnon).then(|| {
            let charges = req.scenario.battacor_charges.filter(|_| record["configurationKey"] == "battacorCharges");
            CycleSpec {
                hits: charges.map_or_else(|| num(&record["killsPerUse"]), |n| n as f64),
                enter: num(&record["switchInSeconds"]), exit: num(&record["switchOutSeconds"]),
                pool: num(&record["shotsPerGauge"]), charge_on: 2, kill_charged: true,
                charge_before_fire: truth(&record["chargeBeforeFire"]),
                damage_scale: charges.map_or_else(|| record["damageScale"].as_f64().unwrap_or(1.0), |n| n as f64),
                source_mode_charge: truth(&record["sourceModeKillChargeTrue"]),
            }
        })
    };
    let selected_burst = burst(weapon, req.mode, profile);
    let base_burst = burst(weapon, if cycle.is_some() { 0 } else { req.mode },
        if cycle.is_some() { base_profile } else { profile });
    let base_burst = base_burst.or_else(|| {
        let v = &weapon.incarnon["burst"];
        (cycle.is_some() && v.is_object()).then(|| (false, v["count"].as_i64().unwrap_or(0), num(&v["delay_seconds"]), false))
    });
    let base_index = if cycle.is_some() { 0 } else { req.mode };
    let mut types = Types::new();
    let deltas: Vec<_> = target.deltas.iter().map(|(name, v)| (types.id(name), *v)).collect();
    let armour_bypass: Vec<_> = target.armour_bypass.iter().map(|name| types.id(name)).collect();
    let shield_bypass: Vec<_> = target.shield_bypass.iter().map(|name| types.id(name)).collect();
    let forced_procs: Vec<_> = req.forced.iter().map(|(name, v)| (types.id(name), *v)).collect();
    let sources = effects.input(&mut types);
    let initial_stacks: Vec<_> = sources.iter().map(|s| s.initial_stacks).collect();
    let (mut encumber, mut cryogenic, mut empowered, mut duplicate, mut fortifier) = (None, None, None, None, None);
    for card in &arcanes.cards {
        let uptime = if card.stacks == Some(0) { 0.0 } else { card.uptime.unwrap_or(1.0) };
        match arcane_status::status(card.record, card.rank) {
            Some(StatusArcane::Encumber(chance)) if uptime != 0.0 => encumber = Some((chance, uptime)),
            Some(StatusArcane::Cryogenic(stacks, radius)) => cryogenic = Some((stacks, uptime, radius)),
            Some(StatusArcane::Empowered(damage)) => empowered = Some((damage, uptime)),
            Some(StatusArcane::Duplicate(chance)) => duplicate = Some((chance, uptime)),
            Some(StatusArcane::Fortifier(multiplier, steal, cap)) => fortifier = Some((multiplier, steal, cap, uptime)),
            _ => {}
        }
    }
    let enervate_card = arcanes.cards.iter().rev().find(|c| arcane_status::enervate(c.record, c.rank));
    let enervate = enervate_card.map(|c| replay::EnervateInput { reset_after: c.rank as i64 + 1,
        min_interval: 1.0 / 30.0, fixed_stacks: c.stacks.map(|v| v as f64), uptime: c.uptime.unwrap_or(1.0),
        ignore_selected: arcane_status::ignore_selected(weapon.path, req.mode) });
    let zero_duration = fields.proc_duration_multiplier <= 0.0
        || fields.proc_duration_types.iter().any(|(_, scale)| *scale <= 0.0);
    let has_co = |e: &Effect| matches!(e.upgrade.as_str(),
        "WEAPON_DAMAGE_IF_VICTIM_PROC_ACTIVE" | "WEAPON_CRIT_CHANCE_IF_VICTIM_PROC_ACTIVE");
    let innate_co = weapon.innate_effects(req.mode).iter().any(has_co)
        || (cycle.is_some() && weapon.innate_effects(0).iter().any(has_co));
    let exact_co_count = schedule.is_none() && (zero_duration || innate_co);
    let onos = &profile["onosCharge"];
    let onos_cost = onos["powerCost"].as_f64();
    let onos_crit_per_hit = evolution.onos_crit_per_hit;
    let provider = Provider { weapon, evolution, effects, schedule, duplicate, exact_co_count,
        onos_cost, onos_crit_per_hit,
        initial_magnetic_stacks: defenses.magnetic as usize,
        beam_ramps: [calibrated_beam(weapon, 0), calibrated_beam(weapon, req.mode)],
        pellet_spool: pellet_spool(weapon, req.mode), views: RefCell::new(Views::default()),
        spores: RefCell::default() };
    let (initial, _) = provider.view(if schedule.is_some() { 0 } else { req.mode }, AttackVariant::Ordinary, false, &initial_stacks, false, false, 0.0, 0.0)?;
    let buzlok_primary = weapon.path == super::request::BUZLOK && req.mode == 0;
    let beacon = if buzlok_primary && req.scenario.beacon_guided {
        let (object, _) = provider.view(1, AttackVariant::Ordinary, false, &initial_stacks, false, false, 0.0, 0.0)?;
        Some(replay::BeaconSpec {
            object, duration: 20.0, crit_bonus: 0.50, travel: req.scenario.distance.unwrap_or(0.0) / 200.0,
        })
    } else { None };
    let zenistar_disc = provider.zenistar_disc(req)?;
    let tier_keys: Vec<_> = effects.tier_terms.iter().enumerate()
        .map(|(i, (key, cap, _))| (effects.sources.len() + i, key.clone(), *cap)).collect();
    let live_types_enabled = innate_co
        || effects.static_terms.iter().chain(effects.sources.iter().flat_map(|s| &s.effects)).any(has_co);
    let melee_rate = schedule.map(|_| provider.views.borrow().packets[initial].fields.fire_rate.f());
    let battery = &profile["battery"];
    let shell = profile;
    let rate_spool = (provider.pellet_spool.is_none() && req.mode == 0 && !is_incarnon).then(|| profile.get("fireRateSpool")).flatten().map(|profile| {
        let start = profile["start"].as_f64().unwrap_or(1.0);
        let end = profile["end"].as_f64().unwrap_or(1.0);
        if let Some(maximum) = profile["nativeMaxShots"].as_u64().filter(|&n| n > 0) {
            replay::RateSpoolSpec::Native { start:start as f32, end:end as f32, maximum:maximum as u32,
                source_rpm:num(&profile["sourceRpm"]), source_rate:profile["sourceRate"].as_f64().unwrap_or(1.0) }
        } else {
            replay::RateSpoolSpec::Reference { start, end, over:profile["overShots"].as_f64().unwrap_or(1.0) }
        }
    });
    let co = &weapon.reference["coProfiles"][weapon.path];
    let status_pool: Vec<_> = if encumber.is_some() || empowered.is_some() {
        arcane_status::STATUS_POOL.into_iter().map(|name| types.id(name)).collect()
    } else { Vec::new() };
    let state = |key: &str| req.scenario.state.and_then(|s| s.get(key)).unwrap_or(&Value::Null);
    let actor_events: Vec<_> = req.scenario.actor_events()
        .map(|(first, interval, kind)| (first, interval, kind.to_owned())).collect();
    let restore = evolution.ammo_restore.as_ref().map(|spec| replay::Restore {
        kind: spec.kind.clone(),
        chance: spec.chance,
        fraction: spec.fraction,
        amount: spec.amount,
        once_per_shot: spec.once_per_shot,
        victim_proc_type: spec.victim_proc_type.as_deref().map(|name| types.id(name)),
    });
    let track_kills = sources.iter().any(|source| !source.actor_only && source.per_event != 0.0
        && source.kind.as_deref() == Some("on-headshot-kill"))
        || restore.as_ref().is_some_and(|spec| spec.kind == "on-headshot-kill");
    let feedback = track_kills || restore.is_some()
        || sources.iter().any(|source| !source.actor_only && source.per_event != 0.0 && source.free_ammo);
    let magnetic_proxy = super::magnetic::proxy(target.record);
    let magnetic_weakness = super::magnetic::weakness(weapon.data, weapon.path);
    let magnetic_electric_immune = super::magnetic::electricity_immune(target.record);
    let run = |weak_draw, cedo_start| {
        req.budget.evaluation()?;
        provider.spores.borrow_mut().carriers.clear();
        let input = TrajectoryInput {
            window: req.window, rate: melee_rate.unwrap_or_else(|| weapon::attack_rate(fields)), forced_procs: forced_procs.clone(),
            onos: (req.mode == 1 && onos_cost.is_some()).then(|| {
                (num(&onos["alignmentShots"]), num(&onos["postFireSeconds"]), num(&onos["rampSeconds"]))
            }),
            onos_crits: onos_cost.is_some() && onos_crit_per_hit > 0.0, cedo_start,
            faction_deltas: deltas.clone(), armour_bypass: armour_bypass.clone(), shield_bypass: shield_bypass.clone(), distance: req.scenario.distance,
            beam_floor: Some(floor(profile, &co[req.mode.to_string()])),
            beam_floor_base: Some(floor(base_profile, &co["0"])),
            burst: selected_burst, burst_rate: Some(num(&weapon.modes[req.mode]["fireRate"])),
            burst_base: base_burst, burst_rate_base: Some(num(&weapon.modes[base_index]["fireRate"])),
            burst_incarnon: selected_burst, burst_rate_incarnon: Some(num(&weapon.modes[req.mode]["fireRate"])),
            target_faction: target.faction.to_owned(), faction_bracket: target.bracket,
            tables: target.tables(&types, None, forced_procs.clone()),
            battery: battery["regenPerSecond"].as_f64().map(|regen| {
                (num(&battery["delayEmptySeconds"]), num(&battery["delayPartialSeconds"]), regen)
            }),
            rate_spool, beacon, zenistar_disc, restore: restore.clone(),
            projectile_state: stackable::State {
                isolated: state("projectileMode") == "isolated",
                manual: state("projectileMode") == "manual", detonate_after: state("detonateAfterShots").as_f64(),
                wait: num(state("detonationWaitSeconds")), mq_augment: effects.mq_augment_rank.is_some(),
                ..Default::default()
            },
            shot_combo: if buzlok_primary && req.scenario.aiming {
                Some(replay::ShotCombo::new(false, 5.0, 3.0, 0.5, 3.0).resetting())
            } else if req.scenario.aiming {
                weapon.data.mechanics.get("sniper-mechanics")
                    .and_then(|m| m["weapons"].get(weapon.path))
                    .and_then(|s| s.get("combo"))
                    .filter(|c| c.is_object() && num(&c["min"]) > 0.0)
                    .and_then(|c| {
                        let behaviors = rows(&c["behaviors"]);
                        let active_ok = behaviors.is_empty()
                            || behaviors.iter().any(|v| v == req.mode)
                            || (cycle.is_some() && behaviors.iter().any(|v| v == 0));
                        let incarnon_ok = rows(&c["incarnonModes"]).iter().any(|v| v == req.mode)
                            || behaviors.iter().any(|v| v == 1);
                        active_ok.then(|| replay::ShotCombo::new(
                            incarnon_ok,
                            num(&c["min"]),
                            super::weapon::nonzero(&c["seconds"], 2.0),
                            super::weapon::nonzero(&c["tierBonus"], 0.5),
                            super::weapon::nonzero(&c["tierFactor"], 3.0),
                        ))
                    })
            } else { None },
            shell: shell["reloadPerShell"].as_f64().map(|v| (num(&shell["reloadStart"]), v, num(&shell["reloadEnd"]))),
            shell_mode_switch: truth(&shell["modeSwitchLoadsShell"]), cycle,
            head: req.aim, status_rate_multiplier: if schedule.is_some() { 1.0 } else { status_rate },
            damage_rate_multiplier: if schedule.is_some() { 1.0 } else { damage_rate }, full, ehp,
            melee: schedule.map(|schedule| schedule.spec(tier_keys.clone())), live_types_enabled, weak_draw,
            armour_base: defenses.armour, elemental_armour_strip: req.elemental_strip, extra_scale: 1.0,
            weapon_slot: text(&req.weapon["slot"]).into(), lane_stratum: 0.5, selected_incarnon: is_incarnon && cycle.is_none(),
            reload_after_every_shot: !is_incarnon && truth(weapon.mode_profile("reload-after-shot", req.mode)),
            refill_growth: evolution.refill_growth,
            field_duration: evolution.field_duration,
            punchthrough: num(state("punchthroughTargets")),
            last_round_includes_burst: evolution.last_burst_multishot != 0.0,
            tap: effects.double_tap,
            puncture_armor_strip: evolution.puncture_strip,
            magnetic_proxy, magnetic_weakness, magnetic_electric_immune,
            infinite_ammo: req.scenario.state.and_then(|state| state.get("infiniteAmmo")) == Some(&Value::Bool(true)),
            vip_status_caps: target.vip_status_caps(),
            mercy_target: target.mercy_target(level, truth(&defenses.raw["enhancements"]["eximus"])),
            update45_arcane: arcanes.update45(req),
            initial_self_overguard: num(state("selfOverguard")),
            puncture_cap: 5.0 + fields.proc_max_stacks.iter().find(|(dtype, _)| dtype == "DT_PUNCTURE").map_or(0.0, |v| v.1),
            blocks_radiation: target.record["path"] == "/Lotus/Types/Enemies/Grineer/Disruption/Avatars/DemoDevourerAvatar",
            encumber, cryogenic: cryogenic.map(|(stacks, uptime, _)| (stacks, uptime)), empowered, fortifier, enervate: enervate.clone(),
            status_pool: status_pool.clone(), actor_events: actor_events.clone(), energy_rate: num(state("energySpendPerSecond")),
            sources: sources.clone(), types: types.clone(), initial, score_only, life_curve: matches!(output, Output::LifeCurve),
            ..TrajectoryInput::default()
        };
        let output = match output {
            Output::Timeline => replay::trajectory_sampled(input, &provider),
            Output::LifeCurve => replay::trajectory(input, &provider),
            Output::Kpm | Output::Dps => replay::trajectory_score(input, &provider),
        }.map_err(|error| error.to_string())?;
        Ok::<_, String>(output)
    };
    let kills = |output: &replay::TrajectoryOutput| {
        output.kills as f64 + if ehp != 0.0 { 1.0 - psum(output.pools) / ehp } else { 0.0 }
    };
    let golden = (5.0_f64.sqrt() - 1.0) / 2.0;
    let is_cedo = cedo_alt(weapon, req.mode);
    let first = run(feedback.then_some((true, 0.0, golden, track_kills)), 0)?;
    if matches!(output, Output::LifeCurve) {
        return Ok(ReplayOutput::Details(json!({"targetTotalEhp": ehp,
            "curve": first.details.and_then(|details| details.life_curve)})));
    }
    let weak_branching = feedback && first.weak_uncertainty >= 0.05;
    let branches = if is_cedo || weak_branching {
        let weak_count = if weak_branching { kill_branches } else { 1 };
        let starts = if is_cedo { 4 } else { 1 };
        let mut outputs = Vec::with_capacity(weak_count * starts);
        for i in 0..weak_count {
            let weak = weak_branching.then(|| (false, (i as f64 + 0.5) / weak_count as f64, golden, true));
            for start in 0..starts {
                outputs.push(run(weak, start)?);
            }
        }
        Some(outputs)
    } else { None };
    if score_only {
        let score = |result: &replay::TrajectoryOutput| if matches!(output, Output::Dps) {
            psum(result.totals) / req.window
        } else { kills(result) * 60.0 / req.window };
        let score = branches.as_ref().map_or_else(|| score(&first), |outputs| {
            psum(outputs.iter().map(score)) / outputs.len() as f64
        });
        return Ok(ReplayOutput::from_score(score));
    }
    let scaled;
    let enhancements = if let Some(scale) = health_scale {
        scaled = super::merge(enhancements.clone(), json!({"healthScale": scale}));
        &scaled
    } else { enhancements };
    let serialize = |output: replay::TrajectoryOutput| {
        let score = kills(&output);
        let details = output.details.expect("展示回放必须有事件统计");
        let gauge_limit = weapon.incarnon["hits"].as_i64();
        let mut points = Vec::with_capacity(output.samples.len());
        for point in &output.samples {
            let mut stacks: Map<String, Value> = ST_STACK_NAMES.into_iter().zip(point.stacks)
                .map(|(name, value)| (name.to_owned(), json!(value))).collect();
            if point.frozen || point.stacks[4] == 0.0 { stacks.insert("cold".into(), json!(point.stacks[4] as i64)); }
            let mut trigger_stacks: Map<String, Value> = effects.sources.iter().zip(&point.trigger_stacks)
                .map(|(source, value)| (source.id.clone(), json!(value))).collect();
            let gauge = gauge_limit.filter(|&v| v as f64 == point.gauge).map_or_else(|| json!(point.gauge), |v| json!(v));
            if let Some((card, sample)) = enervate_card.zip(point.enervate.as_ref()) {
                trigger_stacks.insert(text(&card.record["path"]).to_owned(), json!(sample.stacks));
            }
            let mut wire = json!({"time": point.time, "pool": active_pool(point.pools).0, "overguard": point.pools[0],
                "shield": point.pools[1], "health": point.pools[2], "stacks": null, "armour": point.armour,
                "heatArmourStrip": point.heat_strip, "punctureArmourStrip": point.puncture_strip,
                "heatSeedPerTick": point.heat_seed, "punctureCritChance": point.puncture_crit, "coldCritDamage": point.cold_crit,
                "frozen": point.frozen, "totalArmourStrip": point.total_strip, "generation": point.generation,
                "form": point.form, "ammo": point.ammo, "gauge": gauge, "fieldDurationReady": point.field_duration_ready,
                "shots": point.shots, "directDps": point.direct_dps, "dotDps": point.dot_dps, "stepDamage": point.step_damage,
                "syndicatePoints": point.affinity,
            });
            if point.tau_stacks.iter().any(|&count| count > 0.0) {
                wire["tauStacks"] = json!({
                    "DT_SENTIENT": point.tau_stacks[0], "DT_TAU_IMPACT": point.tau_stacks[1],
                    "DT_TAU_PUNCTURE": point.tau_stacks[2], "DT_TAU_SLASH": point.tau_stacks[3],
                });
            }
            wire["stacks"] = Value::Object(stacks);
            wire["triggerStacks"] = Value::Object(trigger_stacks);
            if let Some(sample) = &point.enervate { wire["enervate"] = enervate_payload(sample); }
            points.push(wire);
        }
        let mut series: Vec<_> = effects.sources.iter().enumerate().map(|(index, source)| {
            let series: Vec<_> = output.samples.iter().map(|p| p.trigger_stacks[index]).collect();
            let len = series.len() as f64;
            json!({"id": source.id, "label": source.label, "kind": source.kind, "maxStacks": source.cap, "series": series,
                "conditionText": source.condition_text, "resetOn": source.replay.reset_on, "simulationMode": if source.fixed { "fixed" } else { "events" },
                "avgStacks": psum(series.iter().copied()) / len, "uptime": series.iter().filter(|v| **v > 0.0).count() as f64 / len})
        }).collect();
        if let Some((card, sample)) = enervate_card.zip(details.enervate_sample.as_ref()) {
            let samples: Vec<_> = output.samples.iter().filter_map(|s| s.enervate.as_ref()).collect();
            let average = |read: fn(&replay::EnervateSample) -> f64| {
                if samples.is_empty() { json!(0) } else { json!(psum(samples.iter().map(|s| read(s))) / samples.len() as f64) }
            };
            let mut summary = super::merge(enervate_payload(sample), json!({"id": card.record["path"],
                "label": card.record["nameZh"].as_str().filter(|s| !s.is_empty()).unwrap_or("Secondary Enervate"), "rank": card.rank,
                "resetAfter": card.rank + 1, "flatPerStack": 0.1, "minInterval": 1.0 / 30.0, "uptime": average(|s| s.uptime),
                "ignoreSelected": arcane_status::ignore_selected(weapon.path, req.mode),
                "kind": "enervate", "maxStacks": null, "duration": null, "series": samples.iter().map(|s| s.stacks).collect::<Vec<_>>(),
                "avgStacks": average(|s| s.stacks),
                "mode": if card.stacks.is_some() { "explicit-fixed" } else { "joint-probability-events" },
                "assumptions": arcane_status::ENERVATE_ASSUMPTIONS}));
            if let Some(stacks) = card.stacks { summary["fixedStacks"] = json!(stacks); }
            series.push(summary);
        }
        let mut unsupported = effects.notes.clone();
        if let Some(s) = schedule { unsupported.extend(s.notes.iter().cloned()); }
        if truth(&profile["childSpawnAudit"]) {
            if req.scenario.zymos_contact.is_none() {
                unsupported.push("zymos-child-overlap-off-until-explicit-geometry-policy".into());
            }
            unsupported.push("zymos-child-external-source-context-defaults".into());
        }
        if req.scenario.cycle && is_incarnon && cycle.is_none() { unsupported.push("incarnon-cycle-data-unavailable".into()); }
        let mut limitations = vec![
            "expected-proc-counts-not-Monte-Carlo", "single-target", "non-heat-stacking-procs-expected",
            "single-target-syndicate-no-player-buffs", "electric-gas-shared-expected-clock;random-first-proc-phase-not-branched",
            "electric-gas-adjacent-count-arrival",
            "gas-mixed-duration-cumulative-newer-rank", "spread-hit-loss-not-modeled",
        ];
        let pellet_spool = provider.pellet_spool;
        if matches!(rate_spool.or(pellet_spool.map(|spool| spool.cadence)), Some(replay::RateSpoolSpec::Reference { .. })) {
            limitations.push("fire-rate-spool-reference-transcribed");
        }
        if rate_spool.is_some() {
            limitations.push("fire-rate-spool-resets-on-any-pause");
        }
        if enervate_card.is_some() { limitations.extend(arcane_status::ENERVATE_ASSUMPTIONS); }
        if encumber.is_some() { limitations.extend(["encumber-poisson-status-presence", "encumber-single-target-expected-procs"]); }
        if cryogenic.is_some() { limitations.push("cryogenic-single-target-expected-procs-no-neighbor-burst"); }
        if empowered.is_some() { limitations.extend(["empowered-grouped-expected-instances", "empowered-derived-script-procs-excluded"]); }
        if fortifier.is_some() { limitations.extend(["fortifier-raw-multiply-r5-x8-reference-x9-conflict", "fortifier-player-overguard-no-incoming-damage"]); }
        let total = psum(output.totals);
        let named = |values: replay::NamedDamage| -> Value {
            Value::Object(values.into_iter().map(|(k, v)| (k, json!(v))).collect())
        };
        let stacks: Map<String, Value> = ST_STACK_NAMES.into_iter().zip(output.averaged_stacks)
            .map(|(name, value)| (name.to_owned(), json!(value))).collect();
        let projectile_lifecycle = details.projectiles.map_or_else(|| json!({}),
            |(deployed, merged, explosions, singularities, children)| {
                if children > 0 { limitations.push("stug-child-impact-geometry-unmodeled"); }
                let mut summary = json!({"deployed": deployed, "merged": merged, "explosions": explosions,
                    "singularities": singularities, "childProjectiles": children});
                if details.unmodeled_projectile_remainder > 1e-9 {
                    limitations.push("stug-over-cap-projectile-remainder-unverified");
                    summary["unmodeledRemainder"] = json!(details.unmodeled_projectile_remainder);
                }
                summary
            });
        let projectile_events: Vec<_> = details.projectile_events.into_iter().map(|event| {
            use stackable::EventKind::*;
            let common = |kind| json!({"kind":kind,"time":event.time,"group":event.group,
                "stacks":event.stacks,"targetGeneration":event.generation});
            match event.kind {
                Deploy => common("deploy"),
                Embed => common("embed"),
                Child => common("child"),
                Singularity => common("singularity"),
                OrbRadial => common("orbRadial"),
                Merge { added } => { let mut row = common("merge"); row["addedStacks"] = json!(added); row }
                Explosion { trigger } => { let mut row = common("explosion"); row["trigger"] = json!(trigger); row }
                Children { count } => { let mut row = common("children-created"); row["count"] = json!(count); row }
            }
        }).collect();
        let enemy = target.record;
        let mut result = json!({"shots": output.attacks, "transforms": details.transforms, "reloads": details.reloads,
            "syndicateEvents": details.syndicate_events.into_iter().map(|(time, name, damage)|
                json!({"time": time, "name": name, "damage": damage})).collect::<Vec<_>>(),
            "syndicateWindow": output.totals[3], "limitations": limitations, "unsupported": unsupported,
            "model": "event-expected-v3", "windowSeconds": req.window, "killsPerMinute": score * 60.0 / req.window,
            "windowDps": total / req.window, "directWindow": output.totals[0], "dotWindow": output.totals[1],
            "dotByType": named(details.dot_by_type), "procCounts": named(details.proc_counts), "hitProbability": fields.hit_probability,
            "totalWindowDamage": total, "killsInWindow": score, "targetTotalEhp": ehp, "points": null, "stacks": stacks,
            "triggerSeries": series, "fieldDuration": null, "sniperCombo": null, "melee": schedule.map(|s| s.payload(&details.melee_events)), "manualDetonation": null,
            "chargeVolley": (profile["chargeVolley"].is_object() || (cycle.is_some() && base_profile["chargeVolley"].is_object()))
                .then(|| json!({"policy":"full-magazine","events":details.volley_events.iter().map(|event| json!({
                    "time":replay::round_decimal(event.time,6),"loadedRounds":event.rounds,"chargeSeconds":event.charge,
                    "projectiles":event.projectiles,"perProjectileDamageScale":event.rounds,"ammoCost":event.cost})).collect::<Vec<_>>()})),
            "delayedAttackEvents": details.delayed_attacks, "projectileEvents": projectile_events,
            "projectileLifecycle": projectile_lifecycle, "onosSequence": onos_cost.filter(|_| req.mode == 1).map(|cost| json!({
                "alignmentShots": onos["alignmentShots"], "powerCost": cost,
                "events": details.onos_events.iter().map(|&(time, power, factor, spent, ammo)|
                    json!({"time": time, "kind": if power {"power"} else {"beam"},
                        "ramp": factor, "chargesSpent": spent, "chargesRemaining": ammo})).collect::<Vec<_>>()
            })), "reloadShellEvents": details.reload_shell_events.into_iter()
                .map(|(time, rounds, source, form)| json!({"time": time, "rounds": rounds, "source": source, "form": form})).collect::<Vec<_>>(),
            "cryogenic": cryogenic.map(|(stacks, _, radius)| json!({"coldStacksPerPuncture": stacks as u64, "radiusMeters": radius,
                "expectedColdApplications": details.cryogenic_expected, "neighborTargetsModeled": false})),
            "empowered": empowered.map(|(damage, _)| json!({"damagePerStatus": damage as u64, "expectedInstances": details.empowered.0,
                "windowDamage": output.totals[4], "damageByType": named(details.empowered.1),
                "sourcePolicy": "weapon-status-only-no-script-link-dot-recursion"})), "triggerPolicy": req.scenario.policy,
            "context": {"enemyPath": enemy["path"], "enemyName": if truth(&enemy["nameZh"]) { &enemy["nameZh"] } else { &enemy["nameEn"] },
                "level": level, "steelPath": steel, "enhancements": enhancements},
        });
        result["points"] = Value::Array(points);
        if let Some(disc) = zenistar_disc {
            result["fieldDuration"] = details.zenistar_deployments.first().map_or(Value::Null, |e| json!(e.1 - e.0));
            result["zenistarDisc"] = json!({"deployedAttackSpeedBonus": disc.deployed_speed_bonus,
                "deployments": details.zenistar_deployments.iter().map(|&(start, end, combo)|
                    json!({"time": start, "expires": end, "comboMultiplier": combo})).collect::<Vec<_>>(),
                "auraTicks": details.zenistar_ticks});
        } else if let Some(multiplier) = evolution.field_duration {
            result["fieldDuration"] = json!({"id": "torid-renewed-horror", "multiplier": multiplier,
                "used": details.field_duration.0, "ready": details.field_duration.1});
        }
        if buzlok_primary {
            if req.scenario.aiming {
                result["sniperCombo"] = json!({"minimumHits": 5, "durationSeconds": 3, "resetsCompletely": true,
                    "events": details.scoped_combo_events});
            }
            if let Some(spec) = beacon {
                result["beacon"] = json!({"durationSeconds": spec.duration, "flatCritChance": spec.crit_bonus,
                    "events": details.beacon_events});
            }
        } else if req.scenario.aiming {
            if let Some(c) = weapon.data.mechanics.get("sniper-mechanics")
                .and_then(|m| m["weapons"].get(weapon.path))
                .and_then(|s| s.get("combo"))
                .filter(|c| c.is_object() && num(&c["min"]) > 0.0)
            {
                let behaviors = rows(&c["behaviors"]);
                let active_ok = behaviors.is_empty()
                    || behaviors.iter().any(|v| v == req.mode)
                    || (is_incarnon && behaviors.iter().any(|v| v == 0));
                if active_ok {
                    result["sniperCombo"] = json!({
                        "minimumHits": num(&c["min"]) as i64,
                        "durationSeconds": super::weapon::nonzero(&c["seconds"], 2.0),
                        "tierBonus": super::weapon::nonzero(&c["tierBonus"], 0.5),
                        "tierFactor": super::weapon::nonzero(&c["tierFactor"], 3.0),
                        "resetsCompletely": false,
                    });
                }
            }
        }
        if weapon.path == super::request::RECONIFEX {
            result["perfectReload"] = json!(req.scenario.perfect_reload);
            result["elementalAmmoDamage"] = named(details.elemental_ammo_damage);
        }
        if battery["regenPerSecond"].is_number() {
            result["batteryRecharges"] = json!(details.recharges);
        }
        if is_cedo {
            result["cedoGlaive"] = json!({"sampleEvents": details.cedo_events.iter().map(|(time, element, weight)|
                json!({"time": time, "element": element, "weight": weight})).collect::<Vec<_>>(),
                "averagedStarts": 4});
        }
        if !details.spool_events.is_empty() {
            result["spool"] = json!(details.spool_events.into_iter().map(|event| json!({
                "time": event.time, "pellets": event.pellets, "multishot": event.multishot,
                "fireRate": event.fire_rate, "ammoCost": event.ammo_cost
            })).collect::<Vec<_>>());
        }
        result
    };
    if let Some(outputs) = branches {
        let branches: Vec<_> = outputs.into_iter().map(serialize).collect();
        let mut merged = merge_branches(&branches);
        if weak_branching {
            merged["limitations"].as_array_mut().unwrap().push(json!("weakpoint-kill-feedback-stratified-branches"));
        }
        if is_cedo {
            for key in ["procCounts", "dotByType"] {
                let mut means = Map::new();
                for map in branches.iter().filter_map(|x| x[key].as_object()) {
                    for (kind, value) in map {
                        let sum = num(means.get(kind).unwrap_or(&Value::Null)) + num(value) / branches.len() as f64;
                        means.insert(kind.clone(), json!(sum));
                    }
                }
                merged[key] = Value::Object(means);
            }
            merged["cedoGlaive"] = branches[0]["cedoGlaive"].clone();
        }
        Ok(ReplayOutput::Details(merged))
    } else {
        Ok(ReplayOutput::Details(serialize(first)))
    }
}

fn merge_branches(branches: &[Value]) -> Value {
    fn mean(values: impl Iterator<Item = f64>, count: usize) -> f64 { psum(values) / count as f64 }
    fn merge(values: &[&Value], fallback: &Value) -> Value {
        let first = values[0];
        match first {
            Value::Number(_) if values.iter().all(|v| v.is_number()) =>
                json!(mean(values.iter().map(|v| num(v)), values.len())),
            Value::Object(first) if values.iter().all(|v| v.as_object().is_some_and(|m| {
                m.len() == first.len() && first.keys().all(|key| m.contains_key(key))
            })) => Value::Object(first.keys().map(|key| {
                let column: Vec<_> = values.iter().map(|v| &v[key]).collect();
                (key.clone(), merge(&column, &fallback[key]))
            }).collect()),
            Value::Array(first) if values.iter().all(|v| v.as_array().is_some_and(|a| a.len() == first.len())) =>
                Value::Array((0..first.len()).map(|index| {
                    let column: Vec<_> = values.iter().map(|v| &v[index]).collect();
                    merge(&column, &fallback[index])
                }).collect()),
            _ => fallback.clone(),
        }
    }
    let score = |v: &Value| num(&v["killsPerMinute"]);
    let center = mean(branches.iter().map(score), branches.len());
    let representative = branches.iter().min_by(|a, b| (score(a) - center).abs().total_cmp(&(score(b) - center).abs())).unwrap();
    let mut result = merge(&branches.iter().collect::<Vec<_>>(), representative);
    for key in ["windowSeconds", "hitProbability", "context", "projectileEvents", "projectileLifecycle"] {
        result[key] = representative[key].clone();
    }
    let mut unsupported = Vec::new();
    for item in branches.iter().flat_map(|v| rows(&v["unsupported"])) {
        if !unsupported.contains(item) { unsupported.push(item.clone()); }
    }
    result["unsupported"] = json!(unsupported);
    result
}



fn enervate_payload(sample: &replay::EnervateSample) -> Value {
    json!({"stacks": sample.stacks, "bigCrits": sample.big_crits, "resets": sample.resets,
        "acceptedHits": if sample.fractional_hits { json!(sample.hits) } else { json!(sample.hits as u64) }, "probabilityMass": sample.mass, "states": sample.states})
}
