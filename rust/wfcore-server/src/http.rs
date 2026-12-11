use crate::{catalog, data::{EngineData, Result}};
use crate::simulate::{self, SimCatalog};
use serde_json::{json, Value};
use std::io::{self, Cursor, Read};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use crate::budget::{ComputeBudget, RequestSignal, EXHAUSTED};
use std::thread;
use tiny_http::{Header, Method, Request, Server, StatusCode};

const MAX_REQUEST_BYTES: usize = 128 * 1024;
const CONTENT_TYPE: &str = "application/json; charset=utf-8";

pub struct Service {
    pub data: EngineData,
    optimize_threads: usize,
    quota_limit: usize,
    sim_catalog: SimCatalog,
    health_json: Arc<Vec<u8>>,
    catalog_json: Arc<Vec<u8>>,
    trait_matrix: simulate::build::trait_matrix::Cache,
    analyze: simulate::build::analyze::Cache,
}

impl Service {
    pub fn new(mut data: EngineData) -> Result<Self> {
        let option = |name, default| -> Result<usize> {
            match std::env::var(name) {
                Ok(value) => value.parse().map_err(|_| format!("{name} must be an unsigned integer").into()),
                Err(std::env::VarError::NotPresent) => Ok(default),
                Err(error) => Err(error.into()),
            }
        };
        let configured = option("WF_OPTIMIZE_THREADS", 1)?;
        if configured == 0 { return Err("WF_OPTIMIZE_THREADS must be positive".into()); }
        let optimize_threads = configured.min(thread::available_parallelism().map_or(1, usize::from)).min(32);
        let quota_limit = option("WF_COMPUTE_MAX_EVALUATIONS", usize::MAX)?;
        let health_json = Arc::new(serde_json::to_vec(&data.health())?);
        let catalog = catalog::build_for_service(&mut data)?;
        data.retain_runtime();
        let catalog_json = Arc::new(serde_json::to_vec(&catalog)?);
        let sim_catalog = SimCatalog::from_catalog(catalog, &data);
        Ok(Self { data, optimize_threads, quota_limit, sim_catalog, health_json, catalog_json, trait_matrix: Default::default(), analyze: Default::default() })
    }

    pub fn health_json(&self) -> &[u8] { &self.health_json }

    pub fn catalog_json(&self) -> &[u8] { &self.catalog_json }

    fn dispatch(&self, method: &Method, target: &str, length: Option<&str>, body: impl Read) -> Reply {
        self.dispatch_at(Instant::now(), method, target, length, body, Arc::default())
    }

    fn dispatch_at(&self, started: Instant, method: &Method, target: &str, length: Option<&str>, body: impl Read, signal: Arc<RequestSignal>) -> Reply {
        let path = target.split(['?', '#']).next().unwrap_or_default();
        match (method, path) {
            (Method::Get, "/api/health") => Reply { status: 200, cache: "no-store", body: Arc::clone(&self.health_json) },
            (Method::Get, "/api/catalog") => Reply { status: 200, cache: "no-cache", body: Arc::clone(&self.catalog_json) },
            (Method::Post, "/api/simulate" | "/api/build" | "/api/trait-matrix" | "/api/analyze") => {
                match parse_object(length, body) {
                    Err(reply) => reply,
                    Ok(fields) => {
                        let result = ComputeBudget::configured(
                            started, &fields, self.optimize_threads, self.quota_limit, signal,
                            path == "/api/build",
                        ).and_then(|budget| match path {
                            "/api/build" => simulate::build::run(&self.data, &self.sim_catalog, &fields, &budget)
                                .and_then(|result| budget.finish().map(|_| result)),
                            "/api/trait-matrix" => simulate::build::trait_matrix::run(&self.data, &self.sim_catalog, &fields, &self.trait_matrix, &budget),
                            "/api/analyze" => simulate::build::analyze::run(&self.data, &self.sim_catalog, &fields, &self.analyze, &budget),
                            _ => simulate::run(&self.data, &self.sim_catalog, &fields, &budget)
                                .and_then(|result| budget.finish().map(|_| result)),
                        });
                        match result {
                            Ok(response) => Reply::json(200, &response),
                            Err(message) if message == EXHAUSTED => Reply::error(503, EXHAUSTED, "server compute budget exhausted"),
                            Err(message) => Reply::error(422, "invalid_request", &message),
                        }
                    }
                }
            }
            _ => Reply::error(404, "not_found", "endpoint not found"),
        }
    }

    /// 批处理和 HTTP 共用 JSON 解析、长度限制及路由。
    pub fn simulate_batch(&self, payload: Value) -> Result<Vec<u8>> {
        self.batch(Some("/api/simulate"), payload)
    }

    pub fn build_batch(&self, payload: Value) -> Result<Vec<u8>> {
        self.batch(Some("/api/build"), payload)
    }

    pub fn request_batch(&self, payload: Value) -> Result<Vec<u8>> {
        self.batch(None, payload)
    }

    fn batch(&self, fixed_path: Option<&str>, payload: Value) -> Result<Vec<u8>> {
        let cases = payload.as_array().ok_or("请求批处理输入必须为 JSON 数组")?;
        // Reply bodies already contain complete JSON. Reuse those bytes
        // without building a second tree for the catalog or replay timelines.
        let mut results = vec![b'['];
        for (index, case) in cases.iter().enumerate() {
            let id = case.get("id").ok_or("请求批处理条目缺少 id")?;
            let path = fixed_path.or_else(|| case["path"].as_str()).ok_or("请求批处理条目缺少 path")?;
            let method = if fixed_path.is_some() { Method::Post } else {
                match case["method"].as_str() {
                    Some("GET") => Method::Get,
                    Some("POST") => Method::Post,
                    _ => return Err("请求批处理 method 必须为 GET 或 POST".into()),
                }
            };
            let body = if method == Method::Post {
                serde_json::to_vec(case.get("body").ok_or("请求批处理条目缺少 body")?)?
            } else { Vec::new() };
            let length = body.len().to_string();
            let reply = self.dispatch(&method, path, Some(&length), body.as_slice());
            if index != 0 { results.push(b','); }
            results.extend_from_slice(b"{\"id\":");
            serde_json::to_writer(&mut results, id)?;
            results.extend_from_slice(b",\"status\":");
            serde_json::to_writer(&mut results, &reply.status)?;
            results.extend_from_slice(b",\"response\":");
            results.extend_from_slice(&reply.body);
            results.push(b'}');
        }
        results.push(b']');
        Ok(results)
    }

    fn handle_request(&self, request: &mut Request, started: Instant, signal: Arc<RequestSignal>) -> Reply {
        let method = request.method().clone();
        let target = request.url().to_owned();
        let headers = request.headers();
        let mut lengths = headers.iter().filter(|header| header.field.equiv("Content-Length"));
        let length = lengths.next().map(|header| header.value.as_str().to_owned())
            .filter(|_| lengths.next().is_none() && !headers.iter().any(|header| header.field.equiv("Transfer-Encoding")));
        // tiny_http 会在首次调用 as_reader 时发送 100 Continue。先经过校验，
        // 只有允许读取的请求才取得读取器。
        let body = DeferredBody(request);
        self.dispatch_at(started, &method, &target, length.as_deref(), body, signal)
    }

    fn respond(&self, mut request: Request, started: Instant, signal: Arc<RequestSignal>) -> io::Result<()> {
        let reply = self.handle_request(&mut request, started, signal);
        request.respond(reply.into_http())
    }

    pub fn serve(self, address: SocketAddr, workers: usize) -> Result<()> {
        if !(1..=32).contains(&workers) { return Err("HTTP worker count must be between 1 and 32".into()); }
        let access = RemoteAccess::for_binding(address)?;
        let server = Arc::new(Server::http_with_body_limit(address, MAX_REQUEST_BYTES)?);
        let state = Arc::new(self);
        let threads = state.workers(&server, workers, access)?;
        eprintln!("wfcore-server 监听 {}，工作线程 {workers}", server.server_addr());
        for worker in threads {
            worker.join().map_err(|_| io::Error::other("HTTP 工作线程异常退出"))?;
        }
        Ok(())
    }

    fn workers(self: &Arc<Self>, server: &Arc<Server>, workers: usize, access: Option<RemoteAccess>)
        -> io::Result<Vec<thread::JoinHandle<()>>> {
        let access = access.map(Arc::new);
        let slot = Arc::new(ComputeSlot::default());
        let mut threads = Vec::with_capacity(workers);
        for index in 0..workers {
            let (state, server, access, slot) = (self.clone(), server.clone(), access.clone(), slot.clone());
            threads.push(thread::Builder::new().name(format!("wf-http-{index}")).spawn(move || {
                while let Ok(request) = server.recv() {
                    if let Some(reply) = access.as_ref().and_then(|access| access.reject(&request)) {
                        let _ = request.respond(reply.into_http());
                        continue;
                    }
                    let started = Instant::now();
                    match slot.admit(&request) {
                        Ok(Some(permit)) => {
                            let state = state.clone();
                            let _ = thread::Builder::new().name("wf-compute".into()).spawn(move || {
                                let _ = state.respond(request, started, permit.signal.clone());
                                drop(permit);
                            });
                        }
                        Ok(None) => { let _ = state.respond(request, started, Arc::default()); }
                        Err(reply) => { let _ = request.respond(reply.into_http()); }
                    }
                }
            })?);
        }
        Ok(threads)
    }

}

#[derive(Default)]
struct ComputeSlot(Mutex<Option<(Option<String>, Arc<RequestSignal>)>>);

impl ComputeSlot {
    fn admit(self: &Arc<Self>, request: &Request) -> std::result::Result<Option<ComputePermit>, Reply> {
        let path = request.url().split(['?', '#']).next().unwrap_or("");
        let token = request.headers().iter().find(|h| h.field.equiv("X-WF-Cancel-Token"))
            .map(|h| h.value.as_str()).filter(|token| (16..=128).contains(&token.len()));
        if request.method() == &Method::Delete && path == "/api/compute" {
            return Err(if self.cancel(token) { Reply::json(200, &json!({"cancelled":true})) }
                else { Reply::error(404, "not_found", "no matching active computation") });
        }
        if request.method() == &Method::Post && matches!(path,
            "/api/simulate" | "/api/build" | "/api/trait-matrix" | "/api/analyze") {
            return self.acquire(token).map(Some)
                .ok_or_else(|| Reply::error(503, "engine_busy", "compute worker is busy"));
        }
        Ok(None)
    }

    fn acquire(self: &Arc<Self>, token: Option<&str>) -> Option<ComputePermit> {
        let mut active = self.0.lock().unwrap();
        if active.is_some() { return None; }
        let signal = Arc::<RequestSignal>::default();
        *active = Some((token.map(str::to_owned), signal.clone()));
        Some(ComputePermit { slot: self.clone(), signal })
    }

    fn cancel(&self, token: Option<&str>) -> bool {
        self.0.lock().unwrap().as_ref().is_some_and(|(key, signal)| {
            token.is_some() && token == key.as_deref() && signal.cancel()
        })
    }
}

struct ComputePermit {
    slot: Arc<ComputeSlot>,
    signal: Arc<RequestSignal>,
}

impl Drop for ComputePermit {
    fn drop(&mut self) { self.slot.0.lock().unwrap().take(); }
}

struct RemoteAccess {
    authorization: Vec<u8>,
    window: Mutex<(Instant, u32)>,
}

impl RemoteAccess {
    fn for_binding(address: SocketAddr) -> Result<Option<Self>> {
        if address.ip().is_loopback() { return Ok(None); }
        let token = std::env::var("WF_SERVER_BEARER_TOKEN").unwrap_or_default();
        if !(32..=256).contains(&token.len()) || !token.bytes().all(|c| c.is_ascii_graphic()) {
            return Err("remote binding requires WF_SERVER_BEARER_TOKEN (32–256 printable ASCII bytes)".into());
        }
        Ok(Some(Self { authorization: format!("Bearer {token}").into_bytes(),
            window: Mutex::new((Instant::now(), 0)) }))
    }

    fn reject(&self, request: &Request) -> Option<Reply> {
        let mut window = self.window.lock().unwrap();
        if window.0.elapsed() >= Duration::from_secs(60) { *window = (Instant::now(), 0); }
        if window.1 >= 60 { return Some(Reply::error(429, "rate_limited", "remote request limit reached")); }
        window.1 += 1;
        drop(window);
        let mut headers = request.headers().iter().filter(|h| h.field.equiv("Authorization"));
        let supplied = headers.next().map_or(&[][..], |h| h.value.as_str().as_bytes());
        let matches = supplied.len() == self.authorization.len() && supplied.iter().zip(&self.authorization)
            .fold(0u8, |difference, (a, b)| difference | (a ^ b)) == 0;
        (!matches || headers.next().is_some()).then(|| Reply::error(401, "unauthorized", "valid bearer token required"))
    }
}

struct DeferredBody<'a>(&'a mut Request);

impl Read for DeferredBody<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.0.as_reader().read(buffer)
    }
}

struct Reply {
    status: u16,
    cache: &'static str,
    body: Arc<Vec<u8>>,
}

impl Reply {
    fn error(status: u16, code: &str, message: &str) -> Self {
        Self::json(status, &json!({"error": {"code": code, "message": message}}))
    }

    fn json(status: u16, body: &Value) -> Self {
        Self {
            status, cache: "no-store",
            body: Arc::new(serde_json::to_vec(body).expect("JSON 响应可序列化")),
        }
    }

    fn into_http(self) -> tiny_http::Response<Cursor<SharedBytes>> {
        let length = self.body.len();
        tiny_http::Response::new(
            StatusCode(self.status),
            vec![
                Header::from_bytes("Content-Type", CONTENT_TYPE).unwrap(),
                Header::from_bytes("Cache-Control", self.cache).unwrap(),
            ],
            Cursor::new(SharedBytes(self.body)),
            Some(length),
            None,
        )
    }
}

struct SharedBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for SharedBytes {
    fn as_ref(&self) -> &[u8] { &self.0 }
}

fn parse_length(raw: Option<&str>) -> std::result::Result<usize, Reply> {
    let invalid = || Reply::error(400, "invalid_length", "invalid Content-Length");
    let raw = raw.ok_or_else(invalid)?.trim();
    let digits = raw.strip_prefix(['+', '-']).unwrap_or(raw);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid());
    }
    let length = if raw.starts_with('-') { 0 } else { digits.parse::<usize>().unwrap_or(usize::MAX) };
    if !(1..=MAX_REQUEST_BYTES).contains(&length) {
        return Err(Reply::error(413, "request_too_large", "JSON body must be between 1 and 131072 bytes"));
    }
    Ok(length)
}

fn parse_object(length: Option<&str>, body: impl Read) -> std::result::Result<serde_json::Map<String, Value>, Reply> {
    let length = parse_length(length)?;
    let mut bytes = Vec::with_capacity(length);
    body.take(length as u64).read_to_end(&mut bytes).map_err(|error| {
        Reply::error(400, "invalid_json", &error.to_string())
    })?;
    if bytes.len() != length {
        return Err(Reply::error(400, "invalid_json", "incomplete JSON body"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|error| Reply::error(400, "invalid_json", &error.to_string()))?;
    let payload: Value = serde_json::from_str(text).map_err(|error| Reply::error(400, "invalid_json", &error.to_string()))?;
    match payload {
        Value::Object(fields) => Ok(fields),
        _ => Err(Reply::error(422, "invalid_request", "JSON body must be an object")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::BUILD_LABEL;
    use std::path::Path;
    use std::sync::OnceLock;

    fn state() -> &'static Arc<Service> {
        static SERVICE: OnceLock<Arc<Service>> = OnceLock::new();
        SERVICE.get_or_init(|| {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
            Arc::new(Service::new(EngineData::load(root).expect("加载仓库数据")).expect("构建目录"))
        })
    }

    #[test]
    fn load_repository_data_and_build_catalog() {
        let state = state();
        let catalog: Value = serde_json::from_slice(state.catalog_json()).unwrap();
        assert_eq!(catalog["buildLabel"], BUILD_LABEL);
        assert_eq!(catalog["schemaVersion"], 3);
        assert_eq!(catalog["manualCounts"], json!({"mods": 429, "arcanes": 72, "enemies": 1351}));
        for (name, count) in [("weapons", 690), ("manualMods", 429), ("arcanes", 72), ("enemies", 1351)] {
            assert_eq!(catalog[name].as_array().unwrap().len(), count);
        }
        assert!(catalog["stances"].as_array().is_some_and(|rows| !rows.is_empty()));
        assert!(catalog["utilityMods"].as_array().is_some_and(|rows| !rows.is_empty()));
        assert!(catalog["statsByType"]["rifle"].as_array().is_some_and(|rows| !rows.is_empty()));
        let duviri = "/Lotus/Types/Enemies/Duviri/Avatars/DuviriMeleeAvatar";
        assert_eq!(state.data.enemy(duviri).unwrap()["defenseSources"]["baseLevel"], "agent");
        let burston = "/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston";
        assert_eq!(state.data.weapon(burston).unwrap()["nameEn"], "Burston Prime");
        assert!(state.data.riven_templates["templates"].is_array());
        assert!(state.data.incarnon_defaults["strategies"].is_object());
    }

    const UPDATE45_RIFLE: &str = "/Lotus/Weapons/Grineer/LongGuns/BurstRifle/GrnBurstRifle";
    const UPDATE45_SHOTGUN: &str = "/Lotus/Weapons/Tenno/LongGuns/PrimeRauta/PrimeRauta";
    const UPDATE45_MELEE: &str = "/Lotus/Weapons/Tenno/Melee/Swords/PrimeVitrica/PrimeVitrica";
    const UPDATE45_SECONDARY: &str = "/Lotus/Powersuits/Brysko/BryskoRevolver";
    const SENSATE_ROUNDS: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponTauDamageMod";
    const CRASH_COURSE: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponEventRifleImpactDamageMod";
    const PIERCING_CALIBER: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponEventPunctureDamageMod";
    const FANGED_FUSILLADE: &str = "/Lotus/Upgrades/Mods/Rifle/WeaponEventSlashDamageMod";

    fn update45_request(weapon: &str) -> Value {
        json!({
            "weapon": weapon, "damageModel": "custom", "level": 1, "windowSeconds": 2.0,
            "defenseSnapshot": {"health": 1_000_000, "baseLevel": 1,
                "healthType": "RK_OBJECT", "armourType": "RK_OBJECT", "shieldType": "RK_OBJECT"}
        })
    }

    fn update45_response(input: &Value, status: u16) -> Value {
        let bytes = serde_json::to_vec(input).unwrap();
        let reply = state().dispatch(&Method::Post, "/api/simulate", Some(&bytes.len().to_string()), &bytes[..]);
        assert_eq!(reply.status, status, "{}", String::from_utf8_lossy(&reply.body));
        serde_json::from_slice(&reply.body).unwrap()
    }

    #[test]
    fn update45_tau_physical_coalescing_obeys_explicit_mod_slots() {
        let mut input = update45_request(UPDATE45_RIFLE);
        input["mods"] = json!([{"path": SENSATE_ROUNDS}]);
        let pure_tau = update45_response(&input, 200);
        assert!((pure_tau["moddedStats"]["damageTypes"]["DT_SENTIENT"].as_f64().unwrap() - 27.0).abs() < 1e-8);
        assert!(pure_tau["moddedStats"]["damageTypes"]["DT_TAU_IMPACT"].is_null());

        for tau_slot in [0, 7] {
            input["mods"] = json!([
                {"path": PIERCING_CALIBER, "slot": 4},
                {"path": SENSATE_ROUNDS, "slot": tau_slot},
                {"path": CRASH_COURSE, "slot": 2}
            ]);
            let report = update45_response(&input, 200);
            let types = &report["moddedStats"]["damageTypes"];
            assert!(types["DT_SENTIENT"].is_null());
            assert!(types["DT_IMPACT"].is_null());
            assert!(types["DT_TAU_IMPACT"].as_f64().unwrap() > 0.0);
            assert!(types["DT_PUNCTURE"].as_f64().unwrap() > 0.0);
        }

        input["mods"] = json!([
            {"path": SENSATE_ROUNDS, "slot": 7}, {"path": CRASH_COURSE, "slot": 4},
            {"path": PIERCING_CALIBER, "slot": 2},
            {"path": "/Lotus/Upgrades/Mods/Rifle/WeaponFireDamageMod", "slot": 5},
            {"path": "/Lotus/Upgrades/Mods/Rifle/WeaponFreezeDamageMod", "slot": 6}
        ]);
        let report = update45_response(&input, 200);
        let types = &report["moddedStats"]["damageTypes"];
        assert!(types["DT_TAU_PUNCTURE"].as_f64().unwrap() > 0.0);
        assert!(types["DT_IMPACT"].as_f64().unwrap() > 0.0);
        assert!(types["DT_EXPLOSION"].as_f64().unwrap() > 0.0);
        let elemental = "/Lotus/Weapons/Corpus/LongGuns/CrpFreezeRay/CrpFreezeRayRifle";
        input = update45_request(elemental);
        input["mods"] = json!([{"path": SENSATE_ROUNDS}, {"path": CRASH_COURSE}]);
        let report = update45_response(&input, 200);
        assert!(report["moddedStats"]["damageTypes"]["DT_SENTIENT"].as_f64().unwrap() > 0.0);
        assert!(report["moddedStats"]["damageTypes"]["DT_TAU_IMPACT"].is_null());
    }

    #[test]
    fn update45_physical_mod_values_and_puncture_crit_cap() {
        let mut input = update45_request(UPDATE45_RIFLE);
        input["forcedProcs"] = json!({"DT_PUNCTURE": 6});
        let baseline = update45_response(&input, 200);
        for (path, channel, base_scale, duration) in [
            (PIERCING_CALIBER, "DT_PUNCTURE", 1.0, 1.0),
            (CRASH_COURSE, "DT_IMPACT", 1.6, 1.0),
            (FANGED_FUSILLADE, "DT_SLASH", 1.0, 1.45),
        ] {
            input["mods"] = json!([{"path": path}]);
            let report = update45_response(&input, 200);
            let stats = &report["moddedStats"];
            let damage = baseline["moddedStats"]["damageTypes"][channel].as_f64().unwrap();
            assert!((stats["damageTypes"][channel].as_f64().unwrap() - damage * base_scale * 2.8).abs() < 1e-5);
            assert!((stats["proc_duration_multiplier"].as_f64().unwrap() - duration).abs() < 1e-8);
            let cap = if path == PIERCING_CALIBER { 0.30 } else { 0.25 };
            assert!(report["benchmarkTimeline"]["points"].as_array().unwrap().iter().any(|point| {
                point["punctureCritChance"].as_f64().is_some_and(|value| (value - cap).abs() < 1e-8)
            }));
        }
        input["mods"] = json!([{"path": PIERCING_CALIBER, "rank": 0}]);
        assert_eq!(update45_response(&input, 200)["moddedStats"]["proc_max_stacks"]["DT_PUNCTURE"], 1.0);
    }

    #[test]
    fn update45_weakpoint_mercy_and_kinbound_mods() {
        let mut rifle = update45_request(UPDATE45_RIFLE);
        rifle["headshotChance"] = json!(1.0);
        rifle["mods"] = json!([{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponRifleWeakpointDamageMod"}]);
        let focus = update45_response(&rifle, 200);
        assert!((focus["moddedStats"]["weakpoint_damage_bonus"].as_f64().unwrap() - 1.8).abs() < 1e-8);
        assert!(focus["headshotMix"]["head"]["perHit"].as_f64().unwrap()
            > focus["headshotMix"]["body"]["perHit"].as_f64().unwrap());

        rifle["windowSeconds"] = json!(6.0);
        rifle["defenseSnapshot"]["health"] = json!(650.0);
        rifle["mods"] = json!([{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponWeakpointMercyKillRifleMod"}]);
        let closed = update45_response(&rifle, 200);
        assert_eq!(closed["moddedStats"]["mercy_weakpoint_damage"], 3.0);
        rifle["defenseSnapshot"]["mercyEligible"] = json!(true);
        let open = update45_response(&rifle, 200);
        assert!(open["benchmarkTimeline"]["directWindow"].as_f64().unwrap()
            > closed["benchmarkTimeline"]["directWindow"].as_f64().unwrap());

        let mut shotgun = update45_request(UPDATE45_SHOTGUN);
        shotgun["mods"] = json!([{"path": "/Lotus/Upgrades/Mods/Shotgun/WeaponWeakpointVoidStatusShotgunMod"}]);
        let body = update45_response(&shotgun, 200);
        assert!(body["benchmarkTimeline"]["procCounts"]["DT_VOID"].is_null());
        shotgun["headshotChance"] = json!(1.0);
        let weakpoint = update45_response(&shotgun, 200);
        assert_eq!(weakpoint["moddedStats"]["weakpoint_void_proc_seconds"], 2.0);
        assert!(weakpoint["benchmarkTimeline"]["procCounts"]["DT_VOID"].as_f64().unwrap() > 0.0);

        let hornet = "/Lotus/Upgrades/Mods/Sets/Alliance/PistolAllianceModA";
        let gunslinger = "/Lotus/Upgrades/Mods/Sets/Alliance/PistolAllianceModB";
        let mut pistol = update45_request(UPDATE45_SECONDARY);
        pistol["mods"] = json!([{"path": hornet}, {"path": gunslinger}]);
        let kinbound = update45_response(&pistol, 200);
        assert!((kinbound["moddedStats"]["faction_damage_multipliers"]["Sentient"].as_f64().unwrap()
            - 1.825).abs() < 1e-8);
        assert!((kinbound["moddedStats"]["base_damage_bracket"].as_f64().unwrap() - 3.75).abs() < 1e-8);
        for (kinbound, normal) in [
            (hornet, "/Lotus/Upgrades/Mods/Pistol/WeaponDamageAmountMod"),
            (gunslinger, "/Lotus/Upgrades/Mods/Pistol/WeaponFireRateMod"),
        ] {
            pistol["mods"] = json!([{"path": kinbound}, {"path": normal}]);
            update45_response(&pistol, 422);
        }
    }

    #[test]
    fn update45_weapons_and_arcanes_simulate_with_live_effects() {
        for (weapon, name) in [
            (UPDATE45_SHOTGUN, "Rauta Prime"), (UPDATE45_MELEE, "Vitrica Prime"),
            ("/Lotus/Weapons/Sentients/SentBryskoShotgun/SentBryskoShotgunPlayer", "Vondar"),
            ("/Lotus/Weapons/Sentients/SentEntTonfa/SentEntTonfaWeapon", "Dabormu"),
            ("/Lotus/Weapons/Sentients/SentEntBryskoFists/SentEntBryskoFistWeaponPlayer", "Rain & Shine"),
            (UPDATE45_SECONDARY, "Corecracker"),
        ] {
            let report = update45_response(&update45_request(weapon), 200);
            assert_eq!(report["selection"]["weapon"]["nameEn"], name);
            assert!(report["benchmarkTimeline"]["directWindow"].as_f64().unwrap() > 0.0);
        }

        let path = |name| format!("/Lotus/Upgrades/CosmeticEnhancers/Offensive/{name}");
        let damage = |result: &Value| result["benchmarkTimeline"]["directWindow"].as_f64().unwrap();
        let procs = |result: &Value| result["benchmarkTimeline"]["procCounts"].as_object().unwrap()
            .values().filter_map(Value::as_f64).sum::<f64>();
        let mut darkshot = update45_request(UPDATE45_RIFLE);
        darkshot["enemyEnhancements"] = json!({"archimedea": true});
        darkshot["arcanes"] = json!([{"path": path("DamageOGWhileInvisIncreaseCrit")}]);
        let visible = update45_response(&darkshot, 200);
        darkshot["cloaked"] = json!(true);
        let invisible = update45_response(&darkshot, 200);
        assert_eq!(invisible["selection"]["arcanes"][0]["durationSeconds"], 4);
        assert!(damage(&invisible) > damage(&visible));

        let mut chipflip = update45_request(UPDATE45_SHOTGUN);
        chipflip["headshotChance"] = json!(0.5);
        let no_chipflip = update45_response(&chipflip, 200);
        chipflip["arcanes"] = json!([{"path": path("ShotgunCrossBuff")}]);
        let chipped = update45_response(&chipflip, 200);
        assert!(damage(&chipped) > damage(&no_chipflip));
        assert!(procs(&chipped) > procs(&no_chipflip));

        let mut dauntless = update45_request(UPDATE45_SECONDARY);
        dauntless["arcanes"] = json!([{"path": path("ConsumeOGtoIncreaseDamage")}]);
        let no_guard = update45_response(&dauntless, 200);
        dauntless["combatState"] = json!({"selfOverguard": 18});
        let guarded = update45_response(&dauntless, 200);
        assert!(damage(&guarded) > damage(&no_guard));
        assert!(damage(&guarded) < damage(&no_guard) * 1.06);

        let mut scourge = update45_request(UPDATE45_MELEE);
        let none = update45_response(&scourge, 200);
        scourge["arcanes"] = json!([{"path": path("RandomProcsOnCombo")}]);
        let with_procs = update45_response(&scourge, 200);
        assert!(procs(&with_procs) > procs(&none));
        assert_eq!(with_procs["selection"]["arcanes"][0]["eventModel"], "scourge");
    }

    #[test]
    fn health_and_catalog_reuse_serialized_bytes() {
        let state = state();
        let health = state.dispatch(&Method::Get, "/api/health?q=1", None, io::empty());
        assert_eq!((health.status, health.cache), (200, "no-store"));
        let payload: Value = serde_json::from_slice(&health.body).unwrap();
        assert_eq!(payload["ok"], true);
        assert_eq!(payload["buildLabel"], BUILD_LABEL);
        assert_eq!(payload["schemaVersion"], 3);
        let fingerprint = payload["engineFingerprint"].as_str().unwrap();
        assert_eq!(fingerprint.len(), 16);
        assert!(fingerprint.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        let left = state.dispatch(&Method::Get, "/api/catalog", None, io::empty());
        let right = state.dispatch(&Method::Get, "/api/catalog", None, io::empty());
        assert_eq!((left.status, left.cache), (200, "no-cache"));
        assert!(Arc::ptr_eq(&left.body, &right.body));
        for (reply, cache) in [(health, "no-store"), (left, "no-cache")] {
            let response = reply.into_http();
            assert!(response.headers().iter().any(|header| {
                header.field.equiv("Content-Type") && header.value.as_str() == CONTENT_TYPE
            }));
            assert!(response.headers().iter().any(|header| {
                header.field.equiv("Cache-Control") && header.value.as_str() == cache
            }));
        }
    }

    #[test]
    fn routing_and_request_validation() {
        let state = state();
        let check = |method, path, length, body, status, code| {
            let reply = state.dispatch(method, path, length, body);
            assert_eq!((reply.status, reply.cache), (status, "no-store"));
            let payload: Value = serde_json::from_slice(&reply.body).unwrap();
            assert_eq!(payload["error"]["code"], Value::String(code));
            assert!(payload["error"]["message"].as_str().is_some_and(|v| !v.is_empty()));
        };
        for (length, body, status, code) in [
            (None, b"".as_slice(), 400, "invalid_length"),
            (Some("NaN"), b"".as_slice(), 400, "invalid_length"),
            (Some("0"), b"".as_slice(), 413, "request_too_large"),
            (Some("131073"), b"".as_slice(), 413, "request_too_large"),
            (Some("999999999999999999999999"), b"".as_slice(), 413, "request_too_large"),
            (Some("1"), b"\xff".as_slice(), 400, "invalid_json"),
            (Some("1"), b"{".as_slice(), 400, "invalid_json"),
            (Some("2"), b"[".as_slice(), 400, "invalid_json"),
            (Some("2"), b"[]".as_slice(), 422, "invalid_request"),
        ] {
            check(&Method::Post, "/api/simulate", length, body, status, code.to_owned());
        }
        check(&Method::Post, "/api/analyze", Some("2"), b"{}".as_slice(), 422, "invalid_request".to_owned());
        check(&Method::Post, "/api/trait-matrix", Some("2"), b"{}".as_slice(), 422, "invalid_request".to_owned());
        check(&Method::Post, "/api/build", Some("2"), b"{}".as_slice(), 422, "invalid_request".to_owned());
        check(&Method::Get, "/missing", None, b"".as_slice(), 404, "not_found".to_owned());
        check(&Method::Post, "/missing", None, b"".as_slice(), 404, "not_found".to_owned());
        let mut max_body = vec![b' '; MAX_REQUEST_BYTES];
        max_body[..2].copy_from_slice(b"{}");
        check(&Method::Post, "/api/simulate", Some("131072"), &max_body, 422, "invalid_request".to_owned());
    }

    #[test]
    fn transport_keeps_oversized_length_for_the_json_error() {
        // 模拟只送来头的客户端。长度上限在 tiny_http 建立 body 读取器前生效。
        let mut request: Request = tiny_http::TestRequest::new()
            .with_method(Method::Post)
            .with_path("/api/simulate")
            .with_header(Header::from_bytes("Content-Length", usize::MAX.to_string()).unwrap())
            .with_body_limit(MAX_REQUEST_BYTES)
            .into();
        let reply = state().handle_request(&mut request, Instant::now(), Arc::default());
        let body: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(reply.status, 413);
        assert_eq!(body["error"]["code"], "request_too_large");
        let response = reply.into_http();
        assert!(response.headers().iter().any(|header| {
            header.field.equiv("Cache-Control") && header.value.as_str() == "no-store"
        }));
        request.respond(response).unwrap();
    }
    #[test]
    fn only_standard_build_uses_the_extended_deadline() {
        let state = state();
        for (path, age, status) in [
            ("/api/build", 130, 422),
            ("/api/build", 601, 503),
            ("/api/simulate", 130, 503),
        ] {
            let started = Instant::now() - std::time::Duration::from_secs(age);
            // 缺少 weapon 的请求应在仍有预算时进入参数校验。
            let reply = state.dispatch_at(
                started, &Method::Post, path, Some("2"), &b"{}"[..], Arc::default(),
            );
            assert_eq!(reply.status, status, "{path} at {age} seconds");
            let body: Value = serde_json::from_slice(&reply.body).unwrap();
            let expected = if status == 503 { EXHAUSTED } else { "invalid_request" };
            assert_eq!(body["error"]["code"], expected, "{path} at {age} seconds");
        }
    }

    #[test]
    fn burston_last_burst_adds_multishot_only_at_magazine_end() {
        let state = state();
        for weapon in ["/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston",
                       "/Lotus/Weapons/Tenno/Rifle/BurstRifle"] {
            let simulate = |tier, mode, duration| {
                let input = json!({"weapon":weapon, "fireMode":mode,
                    "incarnonChoices":{"tier2":tier,"tier3":"3-2","tier4":"4-2"},
                    "enemy":"/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar",
                    "level":170, "windowSeconds":duration, "headshotChance":0,
                    "scenario":{"incarnonCycle":false}});
                let bytes = serde_json::to_vec(&input).unwrap();
                let reply = state.dispatch(&Method::Post, "/api/simulate",
                    Some(&bytes.len().to_string()), &bytes[..]);
                assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
                serde_json::from_slice::<Value>(&reply.body).unwrap()
            };
            let early = simulate("2-1", 0, 1.0);
            let ordinary = simulate("2-2", 0, 1.0);
            assert_eq!(early["benchmarkTimeline"]["directWindow"], ordinary["benchmarkTimeline"]["directWindow"]);
            let full = simulate("2-1", 0, 15.0);
            let control = simulate("2-2", 0, 15.0);
            assert_eq!(full["moddedStats"]["multishot"], control["moddedStats"]["multishot"]);
            assert!(full["benchmarkTimeline"]["directWindow"].as_f64().unwrap()
                > control["benchmarkTimeline"]["directWindow"].as_f64().unwrap());
            let incarnon = simulate("2-1", 1, 15.0);
            let incarnon_control = simulate("2-2", 1, 15.0);
            assert_eq!(incarnon["benchmarkTimeline"]["directWindow"],
                       incarnon_control["benchmarkTimeline"]["directWindow"]);
        }
    }

    #[test]
    fn burston_last_burst_bonus_does_not_scale_with_galvanized_kill_stacks() {
        let state = state();
        let simulate = |tier, policy, stacks| {
            let input = json!({
                "weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston",
                "enemy":"/Lotus/Types/Enemies/Duviri/Avatars/DuviriMeleeAvatar",
                "level":170, "steelPath":true, "windowSeconds":30,
                "enemyEnhancements":{"eximus":false,"noOverguard":true},
                "incarnonChoices":{"tier2":tier,"tier3":"3-3","tier4":"4-2"},
                "mods":[{"path":"/Lotus/Upgrades/Mods/Rifle/WeaponFireIterationsSPMod","rank":10}],
                "scenario":{"triggerPolicy":policy,"distance":1,"aiming":true}
            });
            let bytes = serde_json::to_vec(&input).unwrap();
            let reply = state.dispatch(&Method::Post, "/api/simulate",
                Some(&bytes.len().to_string()), &bytes[..]);
            assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
            let result: Value = serde_json::from_slice(&reply.body).unwrap();
            let replay = &result["benchmarkTimeline"];
            let sources = replay["triggerSeries"].as_array().unwrap();
            assert_eq!(sources.len(), 1);
            assert_eq!(sources[0]["avgStacks"], stacks);
            assert_eq!(replay["shots"], 225);
            assert_eq!(replay["reloads"], 5);
            replay["directWindow"].as_f64().unwrap()
        };
        let zero = simulate("2-2", "emergent", 0.0);
        let five = simulate("2-2", "assumed_max", 5.0);
        let zero_with_bonus = simulate("2-1", "emergent", 0.0);
        let five_with_bonus = simulate("2-1", "assumed_max", 5.0);
        assert!(five > zero && zero_with_bonus > zero);
        let zero_gain = zero_with_bonus - zero;
        let five_gain = five_with_bonus - five;
        assert!((five_gain / zero_gain - 1.0).abs() < 0.005,
            "末连发伤害增量 零层={zero_gain} 五层={five_gain}");
    }

    #[test]
    fn vectis_distance_evolution_applies_only_outside_five_metres() {
        let state = state();
        for weapon in ["/Lotus/Weapons/Tenno/LongGuns/PrimeVectis/PrimeVectisRifle",
                       "/Lotus/Weapons/Tenno/Rifle/TennoSniperRifle"] {
            let simulate = |distance: Option<f64>| {
                let input = json!({"weapon":weapon, "fireMode":0, "incarnonChoices":{"tier2":"2-2"},
                    "enemy":"/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar",
                    "scenario":{"nearestEnemyDistance":distance},"windowSeconds":3});
                let bytes = serde_json::to_vec(&input).unwrap();
                let reply = state.dispatch(&Method::Post, "/api/simulate",
                    Some(&bytes.len().to_string()), &bytes[..]);
                assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
                serde_json::from_slice::<Value>(&reply.body).unwrap()
            };
            for distance in [None, Some(4.0), Some(5.0)] {
                assert_eq!(simulate(distance)["moddedStats"]["multishot"], 1.0);
            }
            assert_eq!(simulate(Some(6.0))["moddedStats"]["multishot"], 1.25);
        }
    }

    #[test]
    fn felarx_mounting_momentum_starts_after_reload_and_resets_on_next_reload() {
        let state = state();
        let simulate = |tier, duration| {
            let input = json!({"weapon":"/Lotus/Weapons/Tenno/Zariman/LongGuns/PumpShotgun/ZarimanPumpShotgun",
                "fireMode":0, "incarnonChoices":{"tier2":"2-2","tier3":tier,"tier4":"4-1","tier5":"5-3"},
                "enemy":"/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar",
                "scenario":{"distance":2},"windowSeconds":duration});
            let bytes = serde_json::to_vec(&input).unwrap();
            let reply = state.dispatch(&Method::Post, "/api/simulate",
                Some(&bytes.len().to_string()), &bytes[..]);
            assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
            serde_json::from_slice::<Value>(&reply.body).unwrap()
        };
        let early = simulate("3-3", 1.0);
        let early_control = simulate("3-2", 1.0);
        assert_eq!(early["benchmarkTimeline"]["directWindow"], early_control["benchmarkTimeline"]["directWindow"]);
        let full = simulate("3-3", 25.0);
        let control = simulate("3-2", 25.0);
        let timeline = &full["benchmarkTimeline"];
        assert!(!timeline["reloadShellEvents"].as_array().unwrap().is_empty());
        assert!(timeline["windowDps"].as_f64().unwrap() > control["benchmarkTimeline"]["windowDps"].as_f64().unwrap());
        let momentum = timeline["triggerSeries"].as_array().unwrap().iter().find(|entry|
            entry["kind"] == "on-shell-reloaded").unwrap();
        assert_eq!(momentum["maxStacks"], 99.0);
        assert_eq!(momentum["resetOn"], json!(["on-reload", "on-holster"]));
        let values = momentum["series"].as_array().unwrap();
        assert_eq!(values[0], 0.0);
        assert!(values.windows(2).any(|pair| pair[0] == 6.0 && pair[1] == 0.0));
        assert_eq!(values.iter().map(|record| record.as_f64().unwrap()).fold(0.0, f64::max), 6.0);
    }

    #[test]
    fn companion_bonds_apply_independently_to_build_and_replay() {
        let state = state();
        let call = |path, input: &Value, expected| {
            let bytes = serde_json::to_vec(input).unwrap();
            let reply = state.dispatch(&Method::Post, path, Some(&bytes.len().to_string()), &bytes[..]);
            assert_eq!(reply.status, expected, "{}", String::from_utf8_lossy(&reply.body));
            serde_json::from_slice::<Value>(&reply.body).unwrap()
        };
        let active = json!({"reinforcedBond": true, "tenaciousBond": true});
        let rifle = "/Lotus/Weapons/Tenno/Rifle/Rifle";
        let enemy = "/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar";
        let mut simulate = json!({"weapon":rifle, "enemy":enemy, "windowSeconds":4,
            "mods":[{"path":"/Lotus/Upgrades/Mods/Rifle/WeaponCritDamageMod","rank":5}]});
        let ordinary = call("/api/simulate", &simulate, 200);
        simulate["scenario"]["combatState"] = active.clone();
        let bonded = call("/api/simulate", &simulate, 200);
        let stat = |result: &Value, key| result["moddedStats"][key].as_f64().unwrap();
        let near = |actual: f64, expected: f64| assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        near(stat(&bonded, "fireRate"), 1.60 * stat(&ordinary, "fireRate"));
        near(stat(&bonded, "critMultiplier"), stat(&ordinary, "critMultiplier") + 1.2);
        assert_eq!(bonded["selection"]["scenario"]["combatState"], active);
        assert!(bonded["benchmarkTimeline"]["shots"].as_u64() > ordinary["benchmarkTimeline"]["shots"].as_u64());

        let mut build = json!({"weapon":rifle, "enemy":enemy, "windowSeconds":1,
            "maxFill":1, "includeArcanes":false});
        let ordinary = call("/api/build", &build, 200);
        build["scenario"]["combatState"] = active.clone();
        let bonded = call("/api/build", &build, 200);
        assert_eq!(bonded["evaluationScenario"]["combatState"], active);
        assert!(stat(&bonded, "fireRate") > stat(&ordinary, "fireRate"));
        assert!(stat(&bonded, "critMultiplier") > stat(&ordinary, "critMultiplier"));

        let mut melee = json!({"weapon":"/Lotus/Weapons/Tenno/Melee/LongSword/LongSword",
            "enemy":enemy, "windowSeconds":1});
        let ordinary = call("/api/simulate", &melee, 200);
        melee["scenario"]["combatState"] = active;
        let bonded = call("/api/simulate", &melee, 200);
        near(stat(&bonded, "fireRate"), stat(&ordinary, "fireRate"));
        near(stat(&bonded, "critMultiplier"), stat(&ordinary, "critMultiplier") + 1.2);
        melee["scenario"]["combatState"]["reinforcedBond"] = json!(0.60);
        call("/api/simulate", &melee, 422);
    }

    #[test]
    fn onos_consecutive_headshots_stack_after_second_weakpoint_hit() {
        let state = state();
        let simulate = |tier5, headshot_chance: f64| {
            let input = json!({
                "weapon":"/Lotus/Weapons/Thanotech/EntratiWristGun/EntratiWristGunWeapon",
                "incarnonChoices":{"tier2":"2-1","tier3":"3-1","tier4":"4-1","tier5":tier5},
                "fireMode":0, "mods":[], "scenario":{"nearestEnemyDistance":4,"distance":2},
                "windowSeconds":15,
                "enemy":"/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar",
                "headshotChance":headshot_chance
            });
            let bytes = serde_json::to_vec(&input).unwrap();
            let reply = state.dispatch(&Method::Post, "/api/simulate",
                Some(&bytes.len().to_string()), &bytes[..]);
            assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
            serde_json::from_slice::<Value>(&reply.body).unwrap()
        };
        let full = simulate("5-1", 1.0);
        let control = simulate("5-3", 1.0);
        let body = simulate("5-1", 0.0);
        let body_control = simulate("5-3", 0.0);
        let half = simulate("5-1", 0.5);

        let unsupported = full["unsupported"].as_array().unwrap();
        assert!(!unsupported.iter().any(|note| note.as_str().unwrap_or_default().starts_with("incarnon-5-1-")),
            "5-1 不应再有未建模提示: {unsupported:?}");
        let series = full["benchmarkTimeline"]["triggerSeries"].as_array().unwrap();
        let entry = series.iter().find(|row| row["kind"] == "on-consecutive-headshot").unwrap();
        assert_eq!(entry["maxStacks"], 4.0);
        let values: Vec<f64> = entry["series"].as_array().unwrap().iter()
            .map(|v| v.as_f64().unwrap()).collect();
        assert_eq!(values[0], 0.0, "首枪弱点不应直接叠层");
        assert!(values.contains(&1.0) && values.contains(&2.0) && values.contains(&3.0));
        assert_eq!(*values.last().unwrap(), 4.0, "连续弱点命中后应稳定达到 4 层");
        assert!(full["benchmarkTimeline"]["windowDps"].as_f64().unwrap()
            > control["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 1.5);

        let body_entry = body["benchmarkTimeline"]["triggerSeries"].as_array().unwrap().iter()
            .find(|row| row["kind"] == "on-consecutive-headshot").unwrap();
        assert_eq!(body_entry["avgStacks"], 0.0);
        assert!((body["benchmarkTimeline"]["windowDps"].as_f64().unwrap()
            - body_control["benchmarkTimeline"]["windowDps"].as_f64().unwrap()).abs() < 1e-6);

        let half_entry = half["benchmarkTimeline"]["triggerSeries"].as_array().unwrap().iter()
            .find(|row| row["kind"] == "on-consecutive-headshot").unwrap();
        let half_avg = half_entry["avgStacks"].as_f64().unwrap();
        assert!(half_avg > 0.1 && half_avg < 4.0, "半爆头期望层数异常: {half_avg}");
    }

    #[test]
    fn analysis_schema_before_cached_response() {
        let state = state();
        let valid = json!({"weapon":"/Lotus/Weapons/Grineer/LongGuns/GrineerM16Homage/GrineerM16Rifle",
            "profile":"ultra", "disposition":1.2, "stats":[{"code":"0","value":178},{"code":"1","value":143}],
            "_reuseIncarnonWitness":true, "_useBakedIncarnonBaselines":true,
            "benchmarkTarget":{"level":170,"windowSeconds":0.1}, "maxFill":1});
        let call = |body: &Value| {
            let bytes = serde_json::to_vec(body).unwrap();
            state.dispatch(&Method::Post, "/api/analyze", Some(&bytes.len().to_string()), &bytes[..])
        };
        let first = call(&valid);
        assert_eq!(first.status, 200, "{}", String::from_utf8_lossy(&first.body));
        let hit = call(&valid);
        assert_eq!(serde_json::from_slice::<Value>(&hit.body).unwrap()["responseCache"], "exact-request-hit");
        for (field, value) in [("_bakeStaticsOnly", json!(true)), ("_bakeIncarnonBaselines", json!([])),
            ("_bakeNegativeClassificationOnly", json!(false)), ("_staticsProfile", json!("deep")),
            ("_cacheDefaultInnate", json!(true)), ("unknown", Value::Null), ("_searchBudgetSeconds", Value::Null),
            ("_searchBudgetSeconds", json!(0)), ("_reuseIncarnonWitness", json!(1)),
            ("_useBakedIncarnonBaselines", json!("true")), ("benchmarkTarget", json!({"_x":0})),
            ("stats", json!([{"code":"0","value":178,"_hidden":1},{"code":"1","value":143}]))] {
            let mut invalid = valid.clone();
            invalid[field] = value;
            let reply = call(&invalid);
            assert_eq!(reply.status, 422, "{field}");
            assert_eq!(serde_json::from_slice::<Value>(&reply.body).unwrap()["error"]["code"], "invalid_request");
        }
    }

    #[test]
    fn latron_radial_flensing_and_kohm_pellet_spool_match_calibrated_mechanics() {
        let state = state();
        let enemy = "/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar";
        let run = |body: Value| {
            let wire = state.simulate_batch(json!([{"id": 1, "body": body}])).unwrap();
            let row: Value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(row[0]["status"], 200, "{}", row[0]["response"]);
            row[0]["response"].clone()
        };
        // 1. Latron Prime Incarnon Flensing Spikes strips armor via its Puncture radial explosion.
        let latron = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/Rifle/LatronPrime",
            "enemy": enemy, "level": 9999, "steelPath": true, "fireMode": 1, "windowSeconds": 10,
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-2", "tier4": "4-1"},
            "mods": [
                {"path": "/Lotus/Upgrades/Mods/Rifle/DualStat/CorruptedCritRateFireRateRifle", "rank": 5},
                {"path": "/Lotus/Upgrades/Mods/Rifle/WeaponCritDamageMod", "rank": 5}
            ],
            "scenario": {"aiming": true, "incarnonCycle": false, "distance": 10}
        }));
        let points = latron["benchmarkTimeline"]["points"].as_array().unwrap();
        let last = points.last().unwrap();
        assert!(last["punctureArmourStrip"].as_f64().unwrap() > 0.9, "expected radial puncture strip: {last}");
        // 2. Kuva Kohm doubles raw export base damage (10 -> 20) and divides status chance across spooled pellets.
        let kohm = run(json!({
            "weapon": "/Lotus/Weapons/Grineer/KuvaLich/LongGuns/Kohm/KuvaKohm",
            "enemy": enemy, "level": 9999, "steelPath": true, "fireMode": 0, "windowSeconds": 30,
            "innateElement": "DT_FIRE", "innateElementValue": 0.6,
            "mods": [
                {"path": "/Lotus/Upgrades/Mods/Shotgun/WeaponFireIterationsSPMod", "rank": 10},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/WeaponStatusChanceSPMod", "rank": 10},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/DualStat/CorruptedCritChanceFireRateShotgun", "rank": 5},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/Expert/WeaponCritDamageModExpert", "rank": 10},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/DualStat/PoisonEventShotgunMod", "rank": 3},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/DualStat/IceEventShotgunMod", "rank": 3},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/WeaponFireRateMod", "rank": 5},
                {"path": "/Lotus/Upgrades/Mods/Shotgun/Expert/WeaponDamageAmountModExpert", "rank": 10}
            ],
            "scenario": {"aiming": true, "distance": 10}
        }));
        let total_procs: f64 = kohm["benchmarkTimeline"]["procCounts"].as_object().unwrap()
            .values().filter_map(Value::as_f64).sum();
        assert!(total_procs > 700.0 && total_procs < 1400.0, "expected spooled per-pellet status division, got {total_procs}");
        let dps = kohm["benchmarkTimeline"]["windowDps"].as_f64().unwrap();
        assert!(dps > 200_000.0 && dps < 270_000.0, "expected Kuva Kohm L9999 DPS near WFSim 242k, got {dps}");
    }

    #[test]
    fn incarnon_adapters_and_reserved_loadout_context_work_end_to_end() {
        let state = state();
        let enemy = "/Lotus/Types/Enemies/Grineer/AIWeek/Avatars/NightwatchHeavyGunnerAvatar";
        let run = |body: Value| {
            let wire = state.simulate_batch(json!([{"id": 1, "body": body}])).unwrap();
            let row: Value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(row[0]["status"], 200, "{}", row[0]["response"]);
            row[0]["response"].clone()
        };
        // 1. Stat conversion: Dera Vandal (SC -> CC) and Vectis Prime (CC -> SC).
        let dera = run(json!({"weapon":"/Lotus/Weapons/ClanTech/Energy/DeraVandal","enemy":enemy,"windowSeconds":5,"incarnonChoices":{"tier4":"4-2"}}));
        assert!((dera["moddedStats"]["critChance"].as_f64().unwrap() - 0.155).abs() < 1e-6);
        assert!(dera["unsupported"].as_array().unwrap().is_empty());
        let vectis = run(json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeVectis/PrimeVectisRifle","enemy":enemy,"windowSeconds":5,"incarnonChoices":{"tier4":"4-3"}}));
        assert!((vectis["moddedStats"]["statusChance"].as_f64().unwrap() - 0.39).abs() < 1e-6);
        assert!(vectis["unsupported"].as_array().unwrap().is_empty());
        // 2. Furis Stormburst (+0.4 multishot per stack on electric victim) vs 2-1.
        let furis_base = run(json!({"weapon":"/Lotus/Weapons/Tenno/Pistol/AutoPistol","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1"},"mods":[{"path":"/Lotus/Upgrades/Mods/Pistol/WeaponElectricityDamageMod","rank":5}]}));
        let furis_storm = run(json!({"weapon":"/Lotus/Weapons/Tenno/Pistol/AutoPistol","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2"},"mods":[{"path":"/Lotus/Upgrades/Mods/Pistol/WeaponElectricityDamageMod","rank":5}]}));
        assert!(furis_storm["benchmarkTimeline"]["windowDps"].as_f64().unwrap() > furis_base["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 1.5);
        assert!(furis_storm["unsupported"].as_array().unwrap().is_empty());
        // 3. Stug 2-1 fire-stacking multishot & 4-3 incarnon form doubling.
        let stug_inc = run(json!({"weapon":"/Lotus/Weapons/Grineer/Pistols/GrineerCrossbow/GrineerGooGun","enemy":enemy,"fireMode":2,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1","tier4":"4-3"}}));
        assert!((stug_inc["moddedStats"]["statusChance"].as_f64().unwrap() - 0.60).abs() < 1e-6);
        assert!(stug_inc["benchmarkTimeline"]["triggerSeries"].as_array().unwrap().iter().any(|s| s["kind"] == "on-fire" && s["avgStacks"].as_f64().unwrap() > 0.0));
        // 4. Sybaris Prime 4-1 formGate doubles status chance only in incarnon form.
        let syb_base = run(json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeSybaris/PrimeSybarisRifle","enemy":enemy,"fireMode":0,"windowSeconds":5,"incarnonChoices":{"tier4":"4-1"}}));
        let syb_inc = run(json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeSybaris/PrimeSybarisRifle","enemy":enemy,"fireMode":1,"windowSeconds":5,"incarnonChoices":{"tier4":"4-1"}}));
        assert!((syb_base["moddedStats"]["statusChance"].as_f64().unwrap() - 0.33).abs() < 1e-6);
        assert!((syb_inc["moddedStats"]["statusChance"].as_f64().unwrap() - 0.53).abs() < 1e-6);
        // 5. Dual Toxocyst 2-2 ability multishot.
        let tox_0 = run(json!({"weapon":"/Lotus/Weapons/Infested/Pistols/InfVomitGun/InfVomitGunWep","enemy":enemy,"windowSeconds":5,"incarnonChoices":{"tier2":"2-2"}}));
        let tox_10 = run(json!({"weapon":"/Lotus/Weapons/Infested/Pistols/InfVomitGun/InfVomitGunWep","enemy":enemy,"windowSeconds":5,"incarnonChoices":{"tier2":"2-2"},"scenario":{"combatState":{"abilityUses":10}}}));
        assert!(tox_10["benchmarkTimeline"]["windowDps"].as_f64().unwrap() > tox_0["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 1.4);
        // 6. Onos 5-2 & Felarx 5-2 punchthrough targets + Felarx 3-1 reload toggle.
        let onos_0 = run(json!({"weapon":"/Lotus/Weapons/Thanotech/EntratiWristGun/EntratiWristGunWeapon","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1","tier3":"3-1","tier4":"4-1","tier5":"5-2"}}));
        let onos_1 = run(json!({"weapon":"/Lotus/Weapons/Thanotech/EntratiWristGun/EntratiWristGunWeapon","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1","tier3":"3-1","tier4":"4-1","tier5":"5-2"},"scenario":{"combatState":{"punchthroughTargets":1}}}));
        assert!(onos_1["benchmarkTimeline"]["windowDps"].as_f64().unwrap() > onos_0["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 2.0);
        let felarx_2 = run(json!({"weapon":"/Lotus/Weapons/Tenno/Zariman/LongGuns/PumpShotgun/ZarimanPumpShotgun","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1","tier3":"3-1","tier4":"4-1","tier5":"5-2"},"scenario":{"combatState":{"punchthroughTargets":2}}}));
        assert!(felarx_2["benchmarkTimeline"]["triggerSeries"].as_array().unwrap().iter().any(|s| s["kind"] == "on-three-enemy-punchthrough" && s["avgStacks"].as_f64().unwrap() > 0.5));
        assert!(felarx_2["benchmarkTimeline"]["triggerSeries"].as_array().unwrap().iter().any(|s| s["kind"] == "on-reload-toggle"));
        // 7. Torid 3-2 field duration & Miter 4-1 charge explosion AoE.
        let torid = run(json!({"weapon":"/Lotus/Weapons/ClanTech/Bio/BioWeapon","enemy":enemy,"windowSeconds":20,"incarnonChoices":{"tier3":"3-2"}}));
        assert!(torid["benchmarkTimeline"]["fieldDuration"]["used"].as_i64().unwrap() >= 1);
        let miter = run(json!({"weapon":"/Lotus/Weapons/Grineer/LongGuns/GrineerSawbladeGun/SawBladeGun","enemy":enemy,"windowSeconds":15,"incarnonChoices":{"tier4":"4-1"}}));
        assert!(miter["benchmarkTimeline"]["procCounts"]["DT_EXPLOSION"].as_f64().unwrap() > 0.0);
        // 8. Bronco energy spent + enemy count & Vasto empty slot + equip from primary & Dread Stalker set.
        let bronco_off = run(json!({"weapon":"/Lotus/Weapons/Tenno/Pistol/BroncoPrime","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2","tier4":"4-1"}}));
        let bronco_on = run(json!({"weapon":"/Lotus/Weapons/Tenno/Pistol/BroncoPrime","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2","tier4":"4-1"},"scenario":{"combatState":{"energySpent":200,"nearbyEnemies":6,"nearbyRadius":6}}}));
        assert!(bronco_on["benchmarkTimeline"]["windowDps"].as_f64().unwrap() > bronco_off["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 2.0);
        let vasto_on = run(json!({"weapon":"/Lotus/Weapons/Tenno/Pistols/PrimeVasto/PrimeVastoPistol","enemy":enemy,"windowSeconds":5,"incarnonChoices":{"tier2":"2-1"},"scenario":{"combatState":{"emptySlots":["primary"]}}}));
        assert!((vasto_on["moddedStats"]["totalDamage"].as_f64().unwrap() - 174.0).abs() < 1e-6);
        let dread_off = run(json!({"weapon":"/Lotus/Weapons/Tenno/Bows/StalkerBow","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2"}}));
        let dread_on = run(json!({"weapon":"/Lotus/Weapons/Tenno/Bows/StalkerBow","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2"},"scenario":{"combatState":{"equippedWeapons":["/Lotus/Weapons/Tenno/ThrowingWeapons/StalkerKunai","/Lotus/Weapons/Tenno/Melee/Scythe/StalkerScytheWeapon"]}}}));
        assert!(dread_on["benchmarkTimeline"]["windowDps"].as_f64().unwrap() > dread_off["benchmarkTimeline"]["windowDps"].as_f64().unwrap());
        // 9. Primary Acuity locks Burston 2-1 last-burst multishot.
        let acuity = json!([{"path":"/Lotus/Upgrades/Mods/Rifle/WeaponWeakpointCriticalChanceMod","rank":10}]);
        let b21 = run(json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-1"},"mods":acuity}));
        let b22 = run(json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston","enemy":enemy,"windowSeconds":10,"incarnonChoices":{"tier2":"2-2"},"mods":acuity}));
        assert!((b21["benchmarkTimeline"]["windowDps"].as_f64().unwrap() - b22["benchmarkTimeline"]["windowDps"].as_f64().unwrap()).abs() < 1e-6);
        // 10. Reserved warframe & companionLoadout context validation and explicit diagnostics.
        let reserved = run(json!({"weapon":"/Lotus/Weapons/ClanTech/Energy/DeraVandal","enemy":enemy,"windowSeconds":5,"scenario":{"combatState":{"warframe":{"path":"/Lotus/Powersuits/Rhino/Rhino","abilityStrength":2.0},"companionLoadout":{"path":"/Lotus/Types/Sentinels/SentinelPowersuits/NautilusPowerSuit"}}}}));
        let unsup = reserved["unsupported"].as_array().unwrap();
        assert!(unsup.contains(&json!("warframe-context-reserved-not-evaluated")));
        assert!(unsup.contains(&json!("companion-loadout-reserved-not-evaluated")));
        let bad = state.simulate_batch(json!([{"id":1,"body":{"weapon":"/Lotus/Weapons/ClanTech/Energy/DeraVandal","enemy":enemy,"windowSeconds":5,"scenario":{"combatState":{"warframe":{"unknownKey":1}}}}}])).unwrap();
        let bad_row: Value = serde_json::from_slice(&bad).unwrap();
        assert_eq!(bad_row[0]["status"], 422);
    }

    #[test]
    fn simulation_wire_identity_and_rate_limit() {
        let state = state();
        let mut body = json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston",
            "enemy":"/Lotus/Types/Enemies/Duviri/Avatars/DuviriMeleeAvatar","windowSeconds":0.1});
        let batch = |body: &Value| state.simulate_batch(json!([{"id":1,"body":body}])).unwrap();
        let wire = batch(&body);
        let row: Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(row[0]["status"], 200, "{}", row[0]["response"]["error"]);
        assert_eq!(row[0]["response"]["buildLabel"], BUILD_LABEL);
        let wire = std::str::from_utf8(&wire).unwrap();
        assert!(!wire.contains("exportDir"));
        let path = json!(state.data.dataset_root).to_string();
        assert!(!wire.contains(path.trim_matches('"')));
        body["combatState"] = json!({"energySpendPerSecond":1000.00001});
        let row: Value = serde_json::from_slice(&batch(&body)).unwrap();
        assert_eq!(row[0]["status"], 422);
    }

    #[test]
    fn exhausted_analysis_returns_legal_uncached_result() {
        let fields = json!({"weapon":"/Lotus/Weapons/Grineer/LongGuns/GrineerM16Homage/GrineerM16Rifle",
            "profile":"ultra","disposition":1.2,"stats":[{"code":"0","value":178},{"code":"1","value":143}],
            "benchmarkTarget":{"level":170,"windowSeconds":0.1},"maxFill":2});
        let state = state();
        let fields = fields.as_object().unwrap();
        let cache = Default::default();
        let run = |quota| {
            let budget = ComputeBudget::new(Instant::now(), fields).unwrap().with_test_quota(quota);
            simulate::build::analyze::run(&state.data, &state.sim_catalog, fields, &cache, &budget)
        };
        assert_eq!(run(0).unwrap_err(), EXHAUSTED);
        let partial = run(30).unwrap();
        assert_eq!(partial["schemaVersion"], 3);
        assert!(partial["actual"]["riven"].is_object());
        assert_eq!(partial["searchStatus"]["status"], "heuristic-budget-limited");
        assert!(partial["searchWork"]["limited"].as_u64().unwrap() > 0);
        assert_eq!(run(0).unwrap_err(), EXHAUSTED);
        let complete = run(20_000).unwrap();
        assert_eq!(complete["responseCache"], "miss");
        assert_eq!(complete["searchWork"]["limited"], 0);
        assert_eq!(run(0).unwrap()["responseCache"], "exact-request-hit");
    }

    #[test]
    fn cancel_admitted_replay_joins_before_reuse() {
        use std::sync::{atomic::{AtomicBool, Ordering}, mpsc};
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let mut service = Service::new(EngineData::load(root).unwrap()).unwrap();
        service.optimize_threads = 4;
        let slot = Arc::new(ComputeSlot::default());
        let request = |method, path, token| -> Request {
            let frame = tiny_http::TestRequest::new().with_method(method).with_path(path);
            match token {
                Some(token) => frame.with_header(Header::from_bytes("X-WF-Cancel-Token", token).unwrap()).into(),
                None => frame.into(),
            }
        };
        let token = Some("example-request-token");
        let compute = || request(Method::Post, "/api/analyze", token);
        let permit = slot.admit(&compute()).ok().flatten().unwrap();
        let (ready, waiting) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let resume = Mutex::new(resume);
        let armed = AtomicBool::new(true);
        permit.signal.after_charge.set(Box::new(move || {
            if thread::current().name() == Some("wf-optimize") && armed.swap(false, Ordering::Relaxed) {
                ready.send(()).unwrap();
                resume.lock().unwrap().recv_timeout(Duration::from_secs(10)).unwrap();
            }
        })).ok().unwrap();
        let input = json!({"weapon":"/Lotus/Weapons/Tenno/LongGuns/PrimeBurston/PrimeBurston",
            "profile":"fast","disposition":1.2,"slotCount":2,"stats":[{"code":"0","value":178},{"code":"1","value":143}],
            "benchmarkTarget":{"level":170,"windowSeconds":0.1}}).to_string();
        let dispatch = |signal| service.dispatch_at(Instant::now(), &Method::Post, "/api/analyze",
            Some(&input.len().to_string()), input.as_bytes(), signal);
        thread::scope(|s| {
            let task = s.spawn(|| {
                let reply = dispatch(permit.signal.clone());
                drop(permit);
                reply
            });
            waiting.recv_timeout(Duration::from_secs(15)).unwrap();
            let busy = slot.admit(&compute()).err().unwrap();
            assert_eq!(busy.status, 503);
            assert_eq!(serde_json::from_slice::<Value>(&busy.body).unwrap()["error"]["code"], "engine_busy");
            for path in ["/api/health", "/api/catalog"] {
                assert!(slot.admit(&request(Method::Get, path, None)).ok().unwrap().is_none());
                assert_eq!(service.dispatch(&Method::Get, path, None, io::empty()).status, 200);
            }
            assert_eq!(slot.admit(&request(Method::Delete, "/api/compute", None)).err().unwrap().status, 404);
            assert_eq!(slot.admit(&request(Method::Delete, "/api/compute", token)).err().unwrap().status, 200);
            assert!(slot.admit(&compute()).is_err());
            release.send(()).unwrap();
            let reply = task.join().unwrap();
            let payload: Value = serde_json::from_slice(&reply.body).unwrap();
            assert_eq!(reply.status, 200);
            assert!(payload["searchWork"]["limited"].as_u64().unwrap() > 0);
        });
        let permit = slot.admit(&compute()).ok().flatten().unwrap();
        let reply = dispatch(permit.signal.clone());
        let result: Value = serde_json::from_slice(&reply.body).unwrap();
        assert_eq!(result["responseCache"], "miss");
        assert_eq!(result["searchWork"]["limited"], 0);
    }

    #[test]
    fn remote_authentication_and_rate_window() {
        let token = "example-token";
        let access = RemoteAccess { authorization: format!("Bearer {token}").into_bytes(),
            window: Mutex::new((Instant::now(), 0)) };
        let empty: Request = tiny_http::TestRequest::new().into();
        assert_eq!(access.reject(&empty).unwrap().status, 401);
        let authorized: Request = tiny_http::TestRequest::new()
            .with_header(Header::from_bytes("Authorization", format!("Bearer {token}")).unwrap()).into();
        for _ in 1..60 { assert!(access.reject(&authorized).is_none()); }
        assert_eq!(access.reject(&authorized).unwrap().status, 429);
        access.window.lock().unwrap().0 -= Duration::from_secs(60);
        assert!(access.reject(&authorized).is_none());
        assert!(RemoteAccess::for_binding("127.0.0.1:0".parse().unwrap()).unwrap().is_none());
    }

    fn loopback() -> (Arc<Server>, SocketAddr) {
        let server = Arc::new(Server::http_with_body_limit(("127.0.0.1", 0), MAX_REQUEST_BYTES)
            .expect("TCP loopback listener required"));
        let addr = server.server_addr().to_ip().unwrap();
        (server, addr)
    }

    fn connect(addr: SocketAddr, bytes: &[u8]) -> std::net::TcpStream {
        use std::io::Write;
        let mut stream = std::net::TcpStream::connect(addr).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(12))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        if let Err(err) = stream.write_all(bytes) {
            assert!(
                matches!(err.kind(), std::io::ErrorKind::BrokenPipe | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted),
                "unexpected tcp write error: {err:?}"
            );
        }
        stream
    }

    fn response(mut stream: std::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                Err(err)
                    if matches!(err.kind(), std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted)
                        && !bytes.is_empty() =>
                {
                    break;
                }
                Err(err) => panic!("unexpected tcp read error: {err:?}"),
            }
        }
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn tcp_header_limits_and_idle_timeout() {
        let (_server, addr) = loopback();
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(8192));
        let headers = format!("GET / HTTP/1.1\r\n{}\r\n", "X: a\r\n".repeat(65));
        let single = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(8192));
        let total = format!("GET / HTTP/1.1\r\n{}\r\n", format!("X: {}\r\n", "a".repeat(4096)).repeat(8));
        for frame in [long, headers, single, total] {
            assert!(response(connect(addr, frame.as_bytes())).starts_with("HTTP/1.1 400"));
        }
        let started = Instant::now();
        assert!(response(connect(addr, b"GET / HTTP/1.1\r\n")).starts_with("HTTP/1.1 408"));
        assert!(started.elapsed() < Duration::from_secs(12));
    }

    #[test]
    fn tcp_capacity_recovery_and_health_during_compute() {
        use std::io::{BufRead, BufReader, Write};
        let state = state();
        let (server, addr) = loopback();
        let health = b"GET /api/health HTTP/1.1\r\n\r\n";
        let clients: Vec<_> = (0..32).map(|_| connect(addr, health)).collect();
        let until = Instant::now() + Duration::from_secs(3);
        while server.num_connections() != 32 && Instant::now() < until { thread::sleep(Duration::from_millis(2)); }
        assert_eq!(server.num_connections(), 32);
        let mut extra = std::net::TcpStream::connect(addr).unwrap();
        extra.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(match extra.read(&mut [0]) {
            Ok(0) => true, Err(e) => matches!(e.kind(), io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted),
            _ => false,
        });
        let workers = state.workers(&server, 1, None).unwrap();
        for client in clients { assert!(response(client).contains("200 OK")); }
        let mut waiting = BufReader::new(connect(addr, b"POST /api/analyze HTTP/1.1\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n"));
        let mut line = String::new();
        waiting.read_line(&mut line).unwrap();
        assert!(line.starts_with("HTTP/1.1 100"));
        let busy = response(connect(addr, b"POST /api/build HTTP/1.1\r\nContent-Length: 2\r\n\r\n{}"));
        assert!(busy.starts_with("HTTP/1.1 503") && busy.contains("engine_busy"));
        assert!(response(connect(addr, health)).contains("200 OK"));
        waiting.get_mut().write_all(b"{}").unwrap();
        let mut rest = String::new();
        waiting.read_to_string(&mut rest).unwrap();
        assert!(rest.contains("422"));
        server.unblock();
        for worker in workers { worker.join().unwrap(); }
    }

    #[test]
    fn gunco_dot_scaling_sniper_mechanics_and_vectis_incarnon_radial() {
        let state = state();
        let enemy = "/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar";
        let run = |body: Value| -> Value {
            let wire = state.simulate_batch(json!([{"id": 1, "body": body}])).unwrap();
            let rows: Value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(rows[0]["status"], 200, "{}", rows[0]["response"]);
            rows[0]["response"].clone()
        };
        // 1. Innate GunCO (Cedo Prime) scales dot_base_damage and Heat DoT with active statuses.
        let cedo = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/PrimeCedo/PrimeCedoWeapon",
            "enemy": enemy, "level": 9999, "steelPath": true, "windowSeconds": 30,
            "mods": [{"path": "/Lotus/Upgrades/Mods/Shotgun/WeaponFireDamageMod", "rank": 5}],
            "scenario": {"aiming": true, "distance": 2}
        }));
        let cedo_dot = cedo["benchmarkTimeline"]["dotWindow"].as_f64().unwrap();
        assert!(cedo_dot > 1300.0, "expected Cedo innate GunCO to scale Heat DoT, got {cedo_dot}");

        // 2. Sniper mechanics: Vectis Prime applies zoom headshot bonus, sniper combo across base + incarnon,
        // and head-only 150 Cold radial in Incarnon form.
        let vectis_body = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/PrimeVectis/PrimeVectisRifle",
            "enemy": enemy, "level": 9999, "steelPath": true, "fireMode": 1, "windowSeconds": 15,
            "headshotChance": 0.0,
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-3"},
            "mods": [{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod", "rank": 10}],
            "scenario": {"aiming": true, "incarnonCycle": true, "combatState": {"gaugeChargingHeadshots": true}}
        }));
        assert_eq!(vectis_body["benchmarkTimeline"]["sniperCombo"]["minimumHits"], 5);
        assert!(vectis_body["moddedStats"]["headshot_bonus_multiplier"].as_f64().unwrap() > 1.5);
        let vectis_head = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/PrimeVectis/PrimeVectisRifle",
            "enemy": enemy, "level": 9999, "steelPath": true, "fireMode": 1, "windowSeconds": 15,
            "headshotChance": 1.0,
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-3"},
            "mods": [{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod", "rank": 10}],
            "scenario": {"aiming": true, "incarnonCycle": true, "combatState": {"gaugeChargingHeadshots": true}}
        }));
        let cold_body = vectis_body["benchmarkTimeline"]["procCounts"]["DT_FREEZE"].as_f64().unwrap_or(0.0);
        let cold_head = vectis_head["benchmarkTimeline"]["procCounts"]["DT_FREEZE"].as_f64().unwrap_or(0.0);
        assert!(cold_head > cold_body, "expected Vectis Incarnon head-only Cold radial: head={cold_head} body={cold_body}");
        assert!(
            vectis_head["benchmarkTimeline"]["windowDps"].as_f64().unwrap()
                > vectis_body["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 4.0
        );
        let vectis_no_aim = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/LongGuns/PrimeVectis/PrimeVectisRifle",
            "enemy": enemy, "level": 9999, "steelPath": true, "fireMode": 1, "windowSeconds": 15,
            "headshotChance": 1.0,
            "incarnonChoices": {"tier2": "2-1", "tier3": "3-1", "tier4": "4-3"},
            "mods": [{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponDamageAmountMod", "rank": 10}],
            "scenario": {"aiming": false, "incarnonCycle": true, "combatState": {"gaugeChargingHeadshots": true}}
        }));
        assert!(vectis_no_aim["benchmarkTimeline"]["sniperCombo"].is_null());
        assert!(
            vectis_head["benchmarkTimeline"]["windowDps"].as_f64().unwrap()
                > vectis_no_aim["benchmarkTimeline"]["windowDps"].as_f64().unwrap() * 2.0
        );
    }

    #[test]
    fn progenitor_coalescing_and_longbow_sharpshot_dot_exclusion() {
        let state = state();
        let enemy = "/Lotus/Types/Enemies/Orokin/OrokinHeavyFemaleAvatar";
        let run = |body: Value| -> Value {
            let wire = state.simulate_batch(json!([{"id": 1, "body": body}])).unwrap();
            let rows: Value = serde_json::from_slice(&wire).unwrap();
            assert_eq!(rows[0]["status"], 200, "{}", rows[0]["response"]);
            rows[0]["response"].clone()
        };
        // 1. Tenet Glaxion (native Cold) + Cold progenitor + Heat mod must coalesce completely into Blast
        //    with zero uncombined Cold and zero false Primary Frostbite procs.
        let glaxion = run(json!({
            "weapon": "/Lotus/Weapons/Corpus/BoardExec/Primary/CrpBEGlaxion/CrpBEGlaxion",
            "enemy": enemy, "level": 9999, "steelPath": true, "windowSeconds": 10,
            "innateElement": "DT_FREEZE", "innateElementValue": 0.6,
            "mods": [{"path": "/Lotus/Upgrades/Mods/Rifle/WeaponFireDamageMod", "rank": 5}],
            "arcanes": [{"path": "/Lotus/Upgrades/CosmeticEnhancers/Offensive/PrimaryCritDmgAndMultishotOnColdProc", "rank": 5}],
            "scenario": {"aiming": true, "distance": 10}
        }));
        let glaxion_types = glaxion["moddedStats"]["damage_types"].as_object().unwrap();
        assert!(glaxion_types.get("DT_EXPLOSION").and_then(Value::as_f64).unwrap_or(0.0) > 0.0);
        assert_eq!(glaxion_types.get("DT_FREEZE").and_then(Value::as_f64).unwrap_or(0.0), 0.0);
        assert_eq!(glaxion["benchmarkTimeline"]["procCounts"]["DT_FREEZE"].as_f64().unwrap_or(0.0), 0.0);

        // 2. Kuva Nukor (innate Radiation compound) + Heat progenitor + Cold mod must form Radiation + Blast
        //    rather than absorbing progenitor Heat into innate Radiation.
        let nukor = run(json!({
            "weapon": "/Lotus/Weapons/Grineer/KuvaLich/Secondaries/Nukor/KuvaNukor",
            "enemy": enemy, "level": 9999, "steelPath": true, "windowSeconds": 5,
            "innateElement": "DT_FIRE", "innateElementValue": 0.6,
            "mods": [{"path": "/Lotus/Upgrades/Mods/Pistol/WeaponFreezeDamageMod", "rank": 5}],
            "scenario": {"aiming": true, "distance": 10}
        }));
        let nukor_types = nukor["moddedStats"]["damage_types"].as_object().unwrap();
        assert!(nukor_types.get("DT_RADIATION").and_then(Value::as_f64).unwrap_or(0.0) > 0.0);
        assert!(nukor_types.get("DT_EXPLOSION").and_then(Value::as_f64).unwrap_or(0.0) > 0.0);
        assert_eq!(nukor_types.get("DT_FREEZE").and_then(Value::as_f64).unwrap_or(0.0), 0.0);
        assert_eq!(nukor_types.get("DT_FIRE").and_then(Value::as_f64).unwrap_or(0.0), 0.0);

        // 3. Longbow Sharpshot multiplies direct hit damage (~4x at R5) without scaling Slash DoT base damage.
        let dread_plain = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/Bows/StalkerBow",
            "enemy": enemy, "level": 9999, "steelPath": true, "windowSeconds": 30,
            "headshotChance": 1.0,
            "mods": [], "arcanes": [],
            "scenario": {"aiming": true, "incarnonCycle": false, "distance": 10}
        }));
        let dread_sharp = run(json!({
            "weapon": "/Lotus/Weapons/Tenno/Bows/StalkerBow",
            "enemy": enemy, "level": 9999, "steelPath": true, "windowSeconds": 30,
            "headshotChance": 1.0,
            "mods": [],
            "arcanes": [{"path": "/Lotus/Upgrades/CosmeticEnhancers/Offensive/LongbowDamageOnHeadshot", "rank": 5}],
            "scenario": {"aiming": true, "incarnonCycle": false, "distance": 10}
        }));
        let plain_dir = dread_plain["benchmarkTimeline"]["directWindow"].as_f64().unwrap();
        let sharp_dir = dread_sharp["benchmarkTimeline"]["directWindow"].as_f64().unwrap();
        let plain_dot = dread_plain["benchmarkTimeline"]["dotWindow"].as_f64().unwrap();
        let sharp_dot = dread_sharp["benchmarkTimeline"]["dotWindow"].as_f64().unwrap();
        assert!(
            sharp_dir > plain_dir * 3.5 && sharp_dir < plain_dir * 4.1,
            "expected ~3.8x-4x direct with Longbow Sharpshot: {sharp_dir}/{plain_dir}"
        );
        assert!(
            (sharp_dot / plain_dot - 1.0).abs() < 0.05,
            "expected ~1x DoT with Longbow Sharpshot: {sharp_dot}/{plain_dot}"
        );
    }

}
