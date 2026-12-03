//! `stackable_projectiles.StackableProjectiles` 管理合并弹组，例如Simulor 的球体、Stug 的凝胶与 Mutalist Quanta的次要射击，并维护嵌入、奇点、爆炸与子弹体时钟。
//!
//! 回放按顺序应用状态机产生的 `Action::Hit`，并调度 `Action::Life` 和 `Action::Child`。

pub const STUG: u8 = 0;
pub const SIMULOR: u8 = 1;
pub const MQ: u8 = 2;

/// 同一组的伤害部件，使用回放属性视图的索引。
#[derive(Clone, Copy, Default)]
pub struct Parts {
    pub embed: Option<usize>,
    pub explosion: Option<usize>,
    pub merge: Option<usize>,
    pub singularity: Option<usize>,
    pub child: Option<usize>,
    pub orb_radial: Option<usize>,
}

pub const EMBED: u8 = 0;
pub const EXPLOSION: u8 = 1;
pub const MERGE: u8 = 2;
pub const SINGULARITY: u8 = 3;
pub const CHILD: u8 = 4;
pub const ORB_RADIAL: u8 = 5;

impl Parts {
    pub fn get(&self, kind: u8) -> Option<usize> {
        match kind {
            EMBED => self.embed,
            EXPLOSION => self.explosion,
            MERGE => self.merge,
            SINGULARITY => self.singularity,
            CHILD => self.child,
            _ => self.orb_radial,
        }
    }
}

/// 弹组时钟读取的展平配置。
#[derive(Clone)]
pub struct Profile {
    pub kind: u8,
    pub embed_seconds: f64,
    pub max_life: f64,
    pub embed_interval: f64,
    pub max_stack: f64,
    pub merge_low: f64,
    pub merge_high: f64,
    /// 合并部件的总伤害 `sum(profile['merge']['damage'].values())`。
    pub merge_native: f64,
    pub attach_at_stack: f64,
    pub singularity_interval: f64,
    pub reset_life: bool,
    pub stacked_life: f64,
    pub initial_stack: f64,
    pub child: bool,
    pub child_max: f64,
    pub child_min: f64,
    pub child_bounces: f64,
    pub child_life: f64,
    pub child_death_multiplier: f64,
    pub child_active_limit: f64,
}

/// 时钟读取的 `combat['projectileState']` 字段。
#[derive(Clone, Default)]
pub struct State {
    pub isolated: bool,
    pub manual: bool,
    pub detonate_after: Option<f64>,
    pub wait: f64,
    pub child_hits: f64,
    pub bounce_hits: f64,
    pub bounce_delay: f64,
    pub child_detonate: Option<f64>,
    pub mq_augment: bool,
}

pub const ACT_EXPLODE: u8 = 0;
pub const ACT_EMBED: u8 = 1;
pub const ACT_SINGULARITY: u8 = 2;
pub const ACT_MANUAL: u8 = 3;

pub enum Action {
    /// 以 `scale` 缩放部件伤害，使用 `multishot` 次命中。
    Hit { part: usize, scale: f64, weight: f64 },
    /// 调度弹组生命周期事件，携带分组、令牌、动作和目标代次。
    Life { time: f64, group: usize, token: i64, action: u8, generation: i64 },
    /// 调度子弹体事件，携带分组、倍率、命中数和目标代次。
    Child { time: f64, group: usize, multiplier: f64, hits: f64, generation: i64 },
}

#[derive(Clone)]
struct Group {
    profile: std::rc::Rc<Profile>,
    parts: Parts,
    generation: i64,
    stacks: f64,
    weight: f64,
    expires: f64,
    token: i64,
    singularity: bool,
    alive: bool,
    next_embed: Option<f64>,
}

#[derive(Clone, Copy)]
pub enum EventKind {
    Deploy,
    Merge { added: f64 },
    Embed,
    Singularity,
    OrbRadial,
    Explosion { trigger: &'static str },
    Children { count: i64 },
    Child,
}

#[derive(Clone)]
pub struct Event {
    pub time: f64,
    pub kind: EventKind,
    pub group: usize,
    pub stacks: f64,
    pub generation: i64,
}

#[derive(Clone)]
pub struct Projectiles {
    pub state: State,
    groups: Vec<Group>,
    active: Option<usize>,
    shots: i64,
    children_alive: Vec<(f64, f64)>,
    pub deployed: f64,
    pub merged: f64,
    pub explosions: i64,
    pub singularities: i64,
    pub child_projectiles: i64,
    pub unmodeled_remainder: f64,
    pub events: Option<Vec<Event>>,
}

impl Projectiles {
    pub fn new(state: State) -> Self {
        Projectiles { state, groups: Vec::new(), active: None, shots: 0, children_alive: Vec::new(), deployed: 0.0, merged: 0.0,
                      explosions: 0, singularities: 0, child_projectiles: 0, unmodeled_remainder: 0.0, events: None }
    }

    pub(crate) fn is_orb(&self) -> bool {
        self.groups.last().is_some_and(|g| g.profile.kind != STUG)
    }

    fn record(&mut self, time: f64, id: usize, kind: EventKind) {
        if let Some(events) = &mut self.events {
            let group = &self.groups[id];
            events.push(Event { time, kind, group: id + 1, stacks: group.stacks, generation: group.generation });
        }
    }

    fn schedule(&self, out: &mut Vec<Action>, time: f64, action: u8, id: usize) {
        let g = &self.groups[id];
        out.push(Action::Life { time, group: id, token: g.token, action, generation: if g.profile.kind == STUG { -1 } else { g.generation } });
    }

    fn hit(&self, out: &mut Vec<Action>, id: usize, kind: u8, scale: f64, weight: Option<f64>) {
        let g = &self.groups[id];
        if let Some(part) = g.parts.get(kind) {
            out.push(Action::Hit { part, scale, weight: weight.unwrap_or(g.weight) });
        }
    }

    fn create(&mut self, out: &mut Vec<Action>, time: f64, profile: &std::rc::Rc<Profile>, parts: Parts, generation: i64,
              stacks: f64, weight: f64) -> usize {
        let lifetime = if profile.kind == STUG { profile.embed_seconds } else { profile.max_life };
        self.groups.push(Group { profile: profile.clone(), parts, generation, stacks, weight, expires: time + lifetime,
                                 token: 0, singularity: false, alive: true, next_embed: None });
        let id = self.groups.len() - 1;
        let expires = self.groups[id].expires;
        self.schedule(out, expires, ACT_EXPLODE, id);
        self.record(time, id, EventKind::Deploy);
        if profile.kind == STUG {
            self.hit(out, id, EMBED, stacks, None);
            self.record(time, id, EventKind::Embed);
            let next = time + profile.embed_interval;
            self.groups[id].next_embed = Some(next);
            self.schedule(out, next, ACT_EMBED, id);
            // 原生出生预叠只写层数，满层回调仅在后续有效合并时执行。
        }
        id
    }

    fn merge(&mut self, out: &mut Vec<Action>, time: f64, id: usize, amount: f64) {
        let profile = self.groups[id].profile.clone();
        let previous = self.groups[id].stacks;
        if previous >= profile.max_stack {
            return;
        }
        let stacks = crate::pymath::pmin(profile.max_stack, previous + amount);
        self.groups[id].stacks = stacks;
        let added = stacks - previous;
        self.merged += added * self.groups[id].weight;
        self.record(time, id, EventKind::Merge { added });
        if (profile.kind == SIMULOR || profile.kind == MQ) && added > 0.0 {
            let (low, high) = (profile.merge_low, profile.merge_high);
            let native = profile.merge_native;
            let over = low + (high - low) * added / profile.max_stack;
            let scale = if over > 0.0 && native != 0.0 { over / native } else { 1.0 };
            self.hit(out, id, MERGE, scale, None);
            if profile.kind == SIMULOR && !self.groups[id].singularity && stacks >= profile.attach_at_stack {
                self.groups[id].singularity = true;
                self.singularities += 1;
                self.schedule(out, time + profile.singularity_interval, ACT_SINGULARITY, id);
            }
        }
        if profile.reset_life {
            self.groups[id].expires = time + profile.stacked_life;
            self.groups[id].token += 1;
            let expires = self.groups[id].expires;
            self.schedule(out, expires, ACT_EXPLODE, id);
            if let Some(next) = self.groups[id].next_embed {
                // 刷新只推迟引爆，嵌入伤害保持原节拍。
                self.schedule(out, next, ACT_EMBED, id);
            }
            if self.groups[id].singularity {
                self.schedule(out, time + profile.singularity_interval, ACT_SINGULARITY, id);
            }
        }
        if profile.kind == STUG && self.groups[id].stacks >= profile.max_stack {
            self.explode(out, time, id, "merge");
        }
    }

    /// 部署一次射击，返回手动引爆增加的等待时间。
    pub fn deploy(&mut self, out: &mut Vec<Action>, time: f64, profile: &std::rc::Rc<Profile>, parts: Parts,
                  multishot: f64, generation: i64) -> f64 {
        let quantity = crate::pymath::pmax(multishot, 0.0);
        self.deployed += quantity;
        self.shots += 1;
        let isolated = self.state.isolated;
        if profile.kind == STUG && !isolated {
            let initial = quantity * profile.initial_stack;
            let amount = profile.max_stack.min(initial);
            if amount <= 1e-9 { return 0.0; }
            // 当前证据只绑定本次主胶团。超出原生单胶团上限的余量留作诊断。
            self.unmodeled_remainder += (initial - amount).max(0.0);
            let current = self.active.filter(|&id| {
                let g = &self.groups[id];
                g.alive && g.generation == generation && g.profile.kind == STUG
                    && g.profile.embed_seconds == profile.embed_seconds && g.profile.max_stack == profile.max_stack
            });
            if let Some(id) = current {
                self.merge(out, time, id, amount);
            } else {
                self.active = Some(self.create(out, time, profile, parts, generation, amount, 1.0));
            }
            return 0.0;
        }
        let full = quantity.trunc();
        let fraction = quantity - full;
        for weight in std::iter::repeat_n(1.0, full as usize).chain((fraction > 1e-9).then_some(fraction)) {
            let current = self.active.filter(|&id| {
                let g = &self.groups[id];
                g.alive && g.generation == generation && g.profile.kind == profile.kind
            });
            if !isolated && current.is_some_and(|id| self.groups[id].stacks >= profile.max_stack) {
                break;
            }
            match (isolated, current) {
                (false, Some(id)) => self.merge(out, time, id, weight * profile.initial_stack),
                _ => {
                    let initial = profile.initial_stack;
                    let (stacks, w) = if isolated { (initial, weight) } else { (initial * weight, 1.0) };
                    let id = self.create(out, time, profile, parts, generation, stacks, w);
                    self.active = self.groups[id].alive.then_some(id);
                }
            }
        }
        if let (SIMULOR, true, Some(batch)) = (profile.kind, self.state.manual, self.state.detonate_after) {
            if batch != 0.0 && self.shots as f64 >= batch {
                self.shots = 0;
                let wait = self.state.wait;
                if isolated {
                    for id in 0..self.groups.len() {
                        if self.groups[id].alive && self.groups[id].generation == generation {
                            self.schedule(out, time + wait, ACT_MANUAL, id);
                        }
                    }
                } else if let Some(id) = self.active.filter(|&id| self.groups[id].generation == generation) {
                    self.schedule(out, time + wait, ACT_MANUAL, id);
                }
                return wait;
            }
        }
        0.0
    }

    fn explode(&mut self, out: &mut Vec<Action>, time: f64, id: usize, trigger: &'static str) {
        if !self.groups[id].alive {
            return;
        }
        self.groups[id].alive = false;
        self.explosions += 1;
        let stacks = self.groups[id].stacks;
        self.record(time, id, EventKind::Explosion { trigger });
        self.hit(out, id, EXPLOSION, stacks, None);
        let profile = self.groups[id].profile.clone();
        let generation = self.groups[id].generation;
        if profile.child {
            let lifetime = profile.child_life.min(self.state.child_detonate.unwrap_or(profile.child_life));
            self.children_alive.retain(|&(end, _)| end > time + 1e-9);
            let available = (profile.child_active_limit - self.children_alive.iter().map(|x| x.1).sum::<f64>()).max(0.0);
            let limit = profile.child_max.min(available);
            let count = if limit > 1.0 { profile.child_min.max((limit * stacks / profile.max_stack).floor()) } else { limit.trunc() };
            if count != 0.0 { self.children_alive.push((time + lifetime, count)); }
            self.child_projectiles += count as i64;
            self.record(time, id, EventKind::Children { count: count as i64 });
            let hits = count.min(self.state.child_hits.trunc());
            if hits > 0.0 {
                let bounces = profile.child_bounces.min(self.state.bounce_hits.trunc());
                let interval = self.state.bounce_delay;
                let mut n = 0.0;
                while n < bounces {
                    if (n + 1.0) * interval < lifetime {
                        out.push(Action::Child { time: time + (n + 1.0) * interval, group: id, multiplier: 1.0, hits, generation });
                    }
                    n += 1.0;
                }
                out.push(Action::Child { time: time + lifetime, group: id, multiplier: profile.child_death_multiplier, hits, generation });
            }
        }
        if profile.kind == MQ && self.state.mq_augment && self.groups[id].parts.orb_radial.is_some() {
            self.record(time, id, EventKind::OrbRadial);
            self.hit(out, id, ORB_RADIAL, 1.0, None);
        }
        if self.active == Some(id) {
            self.active = None;
        }
    }

    /// 处理弹组生命周期事件。
    pub fn life(&mut self, out: &mut Vec<Action>, time: f64, id: usize, token: i64, action: u8) {
        if id >= self.groups.len() || !self.groups[id].alive || token != self.groups[id].token {
            return;
        }
        match action {
            ACT_EXPLODE => self.explode(out, time, id, "timer"),
            ACT_MANUAL => self.explode(out, time, id, "manual"),
            ACT_EMBED if time < self.groups[id].expires => {
                let stacks = self.groups[id].stacks;
                self.hit(out, id, EMBED, stacks, None);
                self.record(time, id, EventKind::Embed);
                let next = time + self.groups[id].profile.embed_interval;
                self.groups[id].next_embed = Some(next);
                self.schedule(out, next, ACT_EMBED, id);
            }
            ACT_SINGULARITY if time < self.groups[id].expires => {
                let interval = self.groups[id].profile.singularity_interval;
                self.record(time, id, EventKind::Singularity);
                self.hit(out, id, SINGULARITY, interval, None);
                self.schedule(out, time + interval, ACT_SINGULARITY, id);
            }
            _ => {}
        }
    }

    /// 处理子弹体事件。
    pub fn child(&mut self, out: &mut Vec<Action>, time: f64, id: usize, multiplier: f64, hits: f64) {
        if id >= self.groups.len() {
            return;
        }
        if hits != 0.0 {
            let weight = hits * self.groups[id].weight;
            self.hit(out, id, CHILD, multiplier, Some(weight));
            self.record(time, id, EventKind::Child);
        }
    }
}
