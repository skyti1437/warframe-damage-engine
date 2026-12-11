use super::{arcane, cards, damage, events, loadout, melee, num, rows, text, timeline, weapon};
use super::{json, EngineData, Map, Request, SimResult, Target, Value};
use super::cards::{Card, Riven};
use super::super::target::Defenses;
use super::weapon::{Effect, Evolution, Weapon};
use indexmap::IndexMap;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use wfcore_lib::{fx::FxHashMap, mods::ModdedFields, replay::Types, tables};
use wfcore_lib::sustained::{sustained_status, SustainedInput};

#[derive(Clone, Copy)]
pub(super) enum Metric<'a> {
    Events,
    WindowDps,
    Proxy,
    Panel(&'a str),
}

#[derive(Clone, Copy)]
pub(super) struct HardnessNode {
    pub seconds: f64,
    pub scale: f64,
    pub spread: f64,
    pub weight: f64,
}

#[derive(Clone, Copy)]
pub(super) struct ReplayOptions<'a> {
    pub scale: Option<f64>,
    pub nodes: &'a [HardnessNode],
    pub branches: usize,
    pub evaluations: Option<&'a Cell<usize>>,
    pub serial_trial: bool,
    pub prior_scores: Option<&'a ScoreMap>,
    pub memo: Option<&'a super::search::BeamMemo>,
}

impl Default for ReplayOptions<'_> {
    fn default() -> Self {
        Self { scale: None, nodes: &[], branches: 16, evaluations: None, serial_trial: false, prior_scores: None, memo: None }
    }
}

#[derive(Clone)]
pub(super) struct Evaluation {
    pub cards: Vec<usize>,
    pub riven_slot: Option<usize>,
    pub score: f64,
    pub capacity: i64,
}

pub(super) struct Panel {
    pub fields: ModdedFields,
    pub heavy: Value,
    pub wire: Value,
    pub count: usize,
}

type LayoutKey = ([usize; 8], Option<usize>);

struct LayoutScore {
    cards: [usize; 8],
    riven_slot: Option<usize>,
    score: f64,
}

pub(super) type ScoreMap = FxHashMap<LayoutKey, f64>;
pub(super) const CACHE_LIMIT: usize = 8192;
#[derive(Default)]
pub(super) struct EventScores(pub RefCell<ScoreMap>);

#[derive(Clone)]
pub(super) struct Evaluator<'a> {
    pub data: &'a EngineData,
    pub req: &'a Request<'a>,
    pub stance: &'a Value,
    pub schedule: Option<&'a melee::Schedule>,
    pub target: &'a Target<'a>,
    pub replay_defenses: &'a Defenses,
    pub proxy_defenses: &'a Defenses,
    pub weapon: &'a Weapon<'a>,
    pub infinite_conditions: &'a Value,
    pub cards: &'a [Card<'a>],
    pub riven: Option<&'a Riven>,
    pub fixed_exilus: Option<&'a Card<'a>>,
    pub arcanes: &'a arcane::Equipped<'a>,
    pub arcane_panel: &'a arcane::Snapshot,
    pub evolution: &'a Evolution,
    pub external: &'a [Effect],
    pub capacity_limit: i64,
    pub shells: &'a HashMap<String, usize>,
    pub replay_options: ReplayOptions<'a>,
    pub event_scores: Option<&'a EventScores>,
}

impl Evaluator<'_> {
    // A caller may recover from a domain error and continue searching. Its
    // remaining allowance must exclude only work preceding that error.
    pub fn optional_trial(&self) -> Self {
        Self { replay_options: ReplayOptions { serial_trial: true, ..self.replay_options }, ..self.clone() }
    }

    pub fn window(&self, selected: &[usize], riven_slot: Option<usize>, special: Option<&Card<'_>>) -> SimResult<Value> {
        let (effects, skipped) = self.terms(selected, riven_slot, special, true);
        let (fields, _, _) = self.panel_fields(self.req, &effects, &skipped, None)?;
        self.replay(selected, special, effects, &fields, timeline::Output::Timeline).map(timeline::ReplayOutput::details)
    }

    pub fn life_curve(&self, best: &Evaluation, seconds: f64) -> SimResult<Value> {
        let req = Request { aim: 0.0, window: seconds,
            ..self.req.clone() };
        let eval = Evaluator { req: &req, replay_options: ReplayOptions {
            scale: Some(1e9), nodes: &[], ..self.replay_options
        }, ..self.clone() };
        let (effects, skipped) = eval.terms(&best.cards, best.riven_slot, eval.fixed_exilus, true);
        let (fields, _, _) = eval.panel_fields(&req, &effects, &skipped, None)?;
        eval.replay(&best.cards, eval.fixed_exilus, effects, &fields, timeline::Output::LifeCurve).map(timeline::ReplayOutput::details)
    }

    fn replay(&self, selected: &[usize], special: Option<&Card<'_>>, terms: Vec<Effect>,
        fields: &ModdedFields, output: timeline::Output) -> SimResult<timeline::ReplayOutput> {
        self.req.budget.check()?;
        let req = self.req;
        let weapon = self.weapon.with_request(req);
        let installed: Vec<_> = selected.iter().map(|i| &self.cards[*i]).chain(special)
            .map(|card| loadout::Card::installed(card.raw, card.rank)).collect();
        let effects = events::Effects::prepare(&weapon, &installed, self.arcanes, terms, self.evolution,
            self.schedule.map(|s| s.route.as_str()), self.infinite_conditions);
        let replay = |scale| {
            timeline::replay_window(&weapon, self.evolution, fields, req, self.target, req.level,
                req.steel, &req.enhancements, self.replay_defenses, scale, &effects, self.schedule, self.arcanes,
                self.stance["statusRateMultiplier"].as_f64().unwrap_or(1.0),
                self.stance["dpsMultiplier"].as_f64().unwrap_or(1.0), output, self.replay_options.branches)
        };
        if self.replay_options.nodes.is_empty() { return replay(self.replay_options.scale); }
        let mut weights = 0.0;
        let mut total = 0.0;
        let mut any = false;
        for node in self.replay_options.nodes {
            let low = replay(Some(node.scale * (1.0 - node.spread)))?.score();
            let value = if node.spread > 0.0 {
                (low + replay(Some(node.scale * (1.0 + node.spread)))?.score()) / 2.0
            } else { low };
            any |= value > 0.0;
            total += node.weight * value.max(1e-12).ln();
            weights += node.weight;
        }
        Ok(timeline::ReplayOutput::from_score(if any { (total / weights).exp() } else { 0.0 }))
    }

    pub fn capacity(&self, cards: &[usize]) -> i64 {
        cards.iter().map(|i| self.cards[*i].cost()).sum::<i64>()
            + self.riven.map_or(0, |r| cards::matching_drain(r.drain(), &r.polarity))
    }

    pub fn can_equip(&self, selected: &[usize]) -> bool {
        self.fits(selected) && selected.iter().enumerate().all(|(i, key)| {
                !selected[..i].iter().any(|other| self.cards[*key].family == self.cards[*other].family)
            })
    }

    fn fits(&self, selected: &[usize]) -> bool {
        selected.len() + usize::from(self.riven.is_some()) <= self.req.slot_count
            && self.capacity(selected) <= self.capacity_limit
    }

    pub fn set_counts<'a>(&'a self, selected: &[usize], special: Option<&'a Card<'_>>) -> IndexMap<&'a str, usize> {
        let mut counts = IndexMap::new();
        for card in selected.iter().map(|i| &self.cards[*i]).chain(special) {
            if !card.set.is_empty() { *counts.entry(card.set.as_str()).or_insert(0) += 1; }
        }
        counts
    }

    pub fn multiplier(&self, card: &Card<'_>, pieces: usize) -> f64 {
        let values = rows(&card.raw["modSetValues"]);
        if pieces < 2 || values.is_empty() { 1.0 } else { 1.0 + num(&values[(pieces - 2).min(values.len() - 1)]) }
    }

    pub fn terms(&self, selected: &[usize], riven_slot: Option<usize>, special: Option<&Card<'_>>,
        arcane: bool) -> (Vec<Effect>, Vec<String>) {
        let counts = self.set_counts(selected, special);
        let mut effects = Vec::new();
        let mut skipped = Vec::new();
        for (slot, card) in selected.iter().map(|i| Some(&self.cards[*i])).chain([None]).enumerate() {
            if riven_slot == Some(slot) {
                if let Some(riven) = self.riven {
                    effects.extend_from_slice(&riven.effects);
                    skipped.extend_from_slice(&riven.skipped);
                }
            }
            if let Some(card) = card.or(special) {
                let scale = self.multiplier(card, counts.get(card.set.as_str()).copied().unwrap_or(0));
                effects.extend(card.effects.iter().cloned().map(|mut e| { e.value *= scale; e }));
                skipped.extend_from_slice(&card.skipped);
            }
        }
        effects.extend_from_slice(&self.evolution.effects);
        if arcane {
            effects.extend_from_slice(&self.arcane_panel.effects);
            skipped.extend_from_slice(&self.arcane_panel.skipped);
            effects.extend_from_slice(self.external);
        }
        for (set, pieces) in counts {
            let Some(&index) = self.shells.get(set) else { continue; };
            let shell = &self.data.mods[index];
            let pieces = pieces.min(shell["setPieces"].as_u64().unwrap_or(u64::MAX) as usize);
            if shell["buffSet"] != true {
                effects.extend(loadout::expand(shell, 0, self.req, &Map::new(), &mut skipped)
                    .into_iter().map(|mut effect| { effect.value *= pieces as f64; effect }));
            } else if super::truth(&shell["runtimeScripts"]) {
                skipped.push(format!("{}: unsupported[set-shell-runtime-script]", text(&shell["path"])));
            }
        }
        (effects, skipped)
    }

    pub(super) fn panel_fields(&self, req: &Request<'_>, effects: &[Effect], skipped: &[String],
        count: Option<usize>) -> SimResult<(ModdedFields, Value, usize)> {
        let weapon = if req.exported_mode_panel { Weapon::new(self.data, req) } else { self.weapon.with_request(req) };
        self.reduce_panel(&weapon, effects, skipped, count, true)
    }

    fn reduce_panel(&self, weapon: &Weapon<'_>, effects: &[Effect], skipped: &[String],
        count: Option<usize>, metadata: bool) -> SimResult<(ModdedFields, Value, usize)> {
        let with_form;
        let effects = if weapon.is_incarnon(weapon.req.mode) && !self.evolution.form_effects.is_empty() {
            with_form = effects.iter().chain(&self.evolution.form_effects).cloned().collect::<Vec<_>>();
            with_form.as_slice()
        } else { effects };
        let reduce = |count| weapon.panel_for_score(effects, count, skipped, metadata);
        let (fields, heavy) = reduce(count.unwrap_or(0) as f64)?;
        if let Some(count) = count { return Ok((fields, heavy, count)); }
        if !metadata && !weapon.uses_status_count(effects) { return Ok((fields, heavy, 0)); }
        let mut types = Types::new();
        let core = weapon::core(&fields, &mut types, self.target.faction, self.target.bracket);
        let count = tables::expected_status_procs(&core, &Vec::new(), false).iter().filter(|(_, v)| *v > 0.0).count();
        if count == 0 { return Ok((fields, heavy, count)); }
        let (fields, heavy) = reduce(count as f64)?;
        Ok((fields, heavy, count))
    }

    pub fn panel(&self, req: &Request<'_>, effects: &[Effect], skipped: &[String], count: Option<usize>) -> SimResult<Panel> {
        let (fields, heavy, count) = self.panel_fields(req, effects, skipped, count)?;
        let mut types = Types::new();
        let core = weapon::core(&fields, &mut types, self.target.faction, self.target.bracket);
        let wire = panel_wire(&fields, &core, &types, req.weapon);
        Ok(Panel { fields, heavy, wire, count })
    }

    pub fn has_element(&self, selected: &[usize], riven_slot: Option<usize>, element: &str) -> SimResult<bool> {
        let (effects, skipped) = self.terms(selected, riven_slot, self.fixed_exilus, true);
        let (fields, _, _) = self.reduce_panel(self.weapon, &effects, &skipped, None, false)?;
        let amount = damage_amount(&fields, element);
        Ok(amount.is_finite() && amount > 0.0)
    }

    pub fn alternate_panel(&self, req: &Request<'_>, effects: &[Effect], skipped: &[String]) -> SimResult<Panel> {
        self.panel(&Request { exported_mode_panel: true, ..req.clone() }, effects, skipped, Some(0))
    }

    pub fn score(&self, selected: &[usize], riven_slot: Option<usize>, special: Option<&Card<'_>>, metric: Metric<'_>,
        element: Option<&str>) -> SimResult<Option<f64>> {
        self.req.budget.check()?;
        // A matrix search installs this cache only for a fixed request, Riven
        // and exilus. The ordered layout still controls elemental fusion.
        if let Some(cache) = self.event_scores.filter(|_| {
            selected.len() <= 8 && matches!(metric, Metric::Events) && element.is_none()
                && special.map(std::ptr::from_ref) == self.fixed_exilus.map(std::ptr::from_ref)
        }) {
            let mut layout = [usize::MAX; 8];
            layout[..selected.len()].copy_from_slice(selected);
            let key = (layout, riven_slot);
            if let Some(&score) = cache.0.borrow().get(&key)
                .or_else(|| self.replay_options.prior_scores.and_then(|scores| scores.get(&key))) {
                return Ok(Some(score));
            }
            let score = self.score_uncached(selected, riven_slot, special, metric, element)?;
            if let Some(score) = score {
                let mut scores = cache.0.borrow_mut();
                if scores.len() + self.replay_options.prior_scores.map_or(0, ScoreMap::len) < CACHE_LIMIT { scores.insert(key, score); }
            }
            return Ok(score);
        }
        self.score_uncached(selected, riven_slot, special, metric, element)
    }

    fn score_uncached(&self, selected: &[usize], riven_slot: Option<usize>, special: Option<&Card<'_>>,
        metric: Metric<'_>, element: Option<&str>) -> SimResult<Option<f64>> {
        if special.is_some_and(|card| selected.iter().any(|&index| self.cards[index].family == card.family)) {
            return Ok(None);
        }
        let req = self.req;
        let weapon = self.weapon.with_request(req);
        let (effects, skipped) = self.terms(selected, riven_slot, special, true);
        if matches!(metric, Metric::Panel(_) | Metric::Proxy) {
            self.req.budget.evaluation()?;
        }
        let (fields, heavy, count) = self.reduce_panel(&weapon, &effects, &skipped, None, matches!(metric, Metric::Panel(_)))?;
        if let Some(name) = element {
            let amount = damage_amount(&fields, name);
            if amount.is_nan() || amount <= 0.0 { return Ok(None); }
        }
        let stance_damage = self.stance["dpsMultiplier"].as_f64().unwrap_or(1.0);
        let stance_status = self.stance["statusRateMultiplier"].as_f64().unwrap_or(1.0);
        let score = match metric {
            Metric::Events | Metric::WindowDps => self.replay(selected, special, effects, &fields,
                if matches!(metric, Metric::Events) { timeline::Output::Kpm } else { timeline::Output::Dps })?.score(),
            Metric::Proxy => {
                let mut types = Types::new();
                let core = weapon::core(&fields, &mut types, self.target.faction, self.target.bracket);
                let defenses = self.proxy_defenses;
                let hit = if req.body.get("hitLocation").is_some_and(|v| v == "head") { self.target.head }
                    else { super::super::target::HitLocation::BODY };
                if self.replay_options.evaluations.is_some() {
                    let mut target = self.target.sustained(defenses, hit);
                    target.shielded = super::truth(&self.target.record["shield"]);
                    sustained_status(&target, SustainedInput { types: &types, core: &core,
                        attacks_per_second: weapon::attack_rate(&fields), status_rate_multiplier: stance_status,
                        damage_rate_multiplier: stance_damage, total: true,
                        magazine: fields.magazine, first_shot_bonus: fields.first_shot_damage_bonus })
                } else {
                    damage::steady_dps(&fields, &core, &types, self.target, defenses, hit, &Vec::new(),
                        stance_status, stance_damage, None)
                }
            }
            Metric::Panel(key) => {
                let mut types = Types::new();
                let core = weapon::core(&fields, &mut types, self.target.faction, self.target.bracket);
                let wire = panel_wire(&fields, &core, &types, req.weapon);
                let projectiles = super::projectiles::preview(&weapon, req, &effects, &skipped, count)?;
                num(&super::projectiles::metrics(&wire, &heavy, &projectiles)[key])
            }
        };
        Ok(Some(score))
    }

    pub fn evaluate(&self, selected: &[usize], metric: Metric<'_>, element: Option<&str>,
        special: Option<&Card<'_>>) -> SimResult<Option<Evaluation>> {
        Ok(self.evaluate_layouts(selected, metric, element, special, true)?.map(|layout| Evaluation {
            cards: layout.cards[..selected.len()].to_vec(), riven_slot: layout.riven_slot,
            score: layout.score, capacity: self.capacity(selected),
        }))
    }

    pub fn rank(&self, selected: &[usize], metric: Metric<'_>) -> SimResult<Option<f64>> {
        Ok(self.evaluate_layouts(selected, metric, None, self.fixed_exilus,
            self.replay_options.evaluations.is_none())?.map(|layout| layout.score))
    }

    fn evaluate_layouts(&self, selected: &[usize], metric: Metric<'_>, element: Option<&str>,
        special: Option<&Card<'_>>, check_families: bool) -> SimResult<Option<LayoutScore>> {
        if let Some(count) = self.replay_options.evaluations { count.set(count.get() + 1); }
        if selected.len() > 8 || !(if check_families { self.can_equip(selected) } else { self.fits(selected) }) {
            return Ok(None);
        }
        let mut best: Option<LayoutScore> = None;
        let (riven_element, riven_order) = self.riven.map_or((0, [0; 4]), |r| cards::element_order(&r.effects));
        let mut slots = [0; 8];
        let mut slot_count = 0;
        for (i, &card) in selected.iter().enumerate() {
            if self.cards[card].elemental != 0 {
                slots[slot_count] = i;
                slot_count += 1;
            }
        }
        let slots = &slots[..slot_count];
        let positions = slots.iter().copied().take(if riven_element == 0 { 0 } else { slot_count })
            .map(Some).chain([self.riven.map(|_| selected.len())]);
        let mode = &self.req.weapon["fireModes"][self.req.mode]["damage"]["types"];
        let physical_type = |effects: &[Effect]| {
            effects.iter().find_map(|effect| {
                let kind = effect.dtype.as_deref()?;
                if effect.upgrade != "WEAPON_PERCENT_BASE_DAMAGE_ADDED" || num(&mode[kind]) <= 0.0 { return None; }
                ["DT_IMPACT", "DT_PUNCTURE", "DT_SLASH"].iter().position(|&dtype| dtype == kind)
                    .map(|index| index + 1)
            })
        };
        let has_tau = num(&mode["DT_SENTIENT"]) > 0.0 || selected.iter().any(|&card| {
            self.cards[card].effects.iter().any(|effect| effect.dtype.as_deref() == Some("DT_SENTIENT"))
        });
        let mut physical = [0usize; 8];
        if has_tau {
            for (slot, &card) in selected.iter().enumerate() {
                physical[slot] = physical_type(&self.cards[card].effects).unwrap_or(0);
            }
        }
        let first_physical_slot = physical.iter().position(|&kind| kind != 0);
        let mut seen = [[0u16; 16]; 4];
        let elements = |order: &[usize], position| {
            let mut first = 0u8;
            let mut rest = 0u8;
            for (slot, card) in order.iter().map(|i| Some(*i)).chain([None]).enumerate() {
                if position == Some(slot) {
                    append_elements(&riven_order, &mut first, &mut rest);
                }
                if let Some(card) = card { append_elements(&self.cards[card].element_order, &mut first, &mut rest); }
            }
            (first, rest)
        };
        for position in positions {
            let original_elements = elements(selected, position);
            let mut score_order = |order: &[usize], (first, rest): (u8, u8), physical: usize| -> SimResult<()> {
                self.req.budget.check()?;
                let signatures = &mut seen[physical][first as usize];
                let bit = 1 << rest;
                if *signatures & bit != 0 { return Ok(()); }
                *signatures |= bit;
                if let Some(score) = self.score(order, position, special, metric, element)? {
                    if best.as_ref().is_none_or(|value| score > value.score) {
                        let mut cards = [0; 8];
                        cards[..order.len()].copy_from_slice(order);
                        best = Some(LayoutScore { cards, riven_slot: position, score });
                    }
                }
                Ok(())
            };
            let mut try_order = |order: &[usize], primary| -> SimResult<()> {
                let Some(first_slot) = first_physical_slot else { return score_order(order, primary, 0); };
                let first_kind = physical[first_slot];
                score_order(order, primary, first_kind)?;
                let mut swapped = [0; 8];
                let swapped = &mut swapped[..order.len()];
                swapped.copy_from_slice(order);
                for slot in first_slot + 1..order.len() {
                    let kind = physical[slot];
                    if kind == 0 || kind == first_kind { continue; }
                    swapped.swap(first_slot, slot);
                    score_order(swapped, elements(swapped, position), kind)?;
                    swapped.swap(first_slot, slot);
                }
                Ok(())
            };
            try_order(selected, original_elements)?;
            if slots.len() >= if position.is_some() { 2 } else { 3 } && original_elements.1 != 0 {
                let mut permutation = [0, 1, 2, 3, 4, 5, 6, 7];
                let permutation = &mut permutation[..slot_count];
                let mut order = [0; 8];
                let order = &mut order[..selected.len()];
                order.copy_from_slice(selected);
                while next_permutation(permutation) {
                    for (slot, index) in slots.iter().zip(permutation.iter()) { order[*slot] = selected[slots[*index]]; }
                    try_order(order, elements(order, position))?;
                }
            }
        }
        Ok(best)
    }

    pub fn screen(&self, selected: &[usize], metric: Metric<'_>) -> SimResult<Option<f64>> {
        Ok(self.evaluate_layouts(selected, metric, None, self.fixed_exilus, true)?.map(|layout| layout.score))
    }

    pub fn fixed(&self, selected: &[usize], slot: Option<usize>, metric: Metric<'_>,
        element: Option<&str>) -> SimResult<Option<Evaluation>> {
        if let Some(count) = self.replay_options.evaluations { count.set(count.get() + 1); }
        if !self.can_equip(selected) { return Ok(None); }
        Ok(self.score(selected, slot, self.fixed_exilus, metric, element)?.map(|score| Evaluation {
            cards: selected.to_vec(), riven_slot: slot, score, capacity: self.capacity(selected)
        }))
    }
}

fn damage_amount(fields: &ModdedFields, name: &str) -> f64 {
    fields.damage_types.0.iter().find_map(|(id, amount)| {
        (wfcore_lib::mods::name(*id) == name).then_some(*amount)
    }).unwrap_or(0.0)
}

fn append_elements(order: &[u8; 4], first: &mut u8, rest: &mut u8) {
    for &bit in order {
        if bit == 0 { break; }
        if (*first | *rest) & bit == 0 {
            if first.count_ones() < 2 {
                *first |= bit;
            } else {
                *rest |= bit;
            }
        }
    }
}

fn next_permutation(values: &mut [usize]) -> bool {
    let Some(index) = values.windows(2).rposition(|row| row[0] < row[1]) else { return false; };
    let after = values.iter().rposition(|v| *v > values[index]).unwrap();
    values.swap(index, after);
    values[index + 1..].reverse();
    true
}

pub(super) fn metrics(panel: &Value, heavy: &Value) -> Value {
    let average = num(&panel["averageHit"]);
    let attack = average * num(&panel["fireRate"]);
    let heavy = heavy["heavy_damage"].as_f64().unwrap_or(attack);
    json!({"shotDamage": average * num(&panel["multishot"]), "burstDps": panel["burstDps"],
        "sustainedDps": panel["sustainedDps"], "attackDps": attack * num(&panel["multishot"]),
        "heavyDamage": heavy, "heavyAttackDps": heavy})
}

pub(super) fn panel_wire(fields: &ModdedFields, core: &tables::Core, types: &Types, weapon: &Value) -> Value {
    let mut wire = damage::panel(fields, core, types, super::rows(&weapon["innateElementCandidates"]));
    let damage = core.total_damage();
    let crit = tables::effective_hit_multiplier(core.crit_chance, core.crit_multiplier,
        core.noncrit_damage_multiplier, 1.0, core.double_crit_chance);
    wire["totalDamage"] = json!(damage);
    wire["averageHit"] = json!(damage * crit * core.falloff_multiplier);
    wire
}
