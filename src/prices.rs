//! Ceny z poe.ninja + formatovani (Ex -> Chaos -> Div).
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::time::Duration;

const BASE: &str = "https://poe.ninja/poe2/api/economy";
const STASH_BASE: &str = "https://poe.ninja/poe2/api/economy/stash/current/item";
/// unikaty a tablety (ceny z obchodu, ne z currency exchange)
pub const UNIQUE_TYPES: &[&str] = &[
    "UniqueWeapons", "UniqueArmours", "UniqueAccessories", "UniqueFlasks", "UniqueCharms", "UniqueJewels", "UniqueTablets",
    "PrecursorTablets",
];
pub const PRICE_TYPES: &[&str] = &[
    "Currency", "Fragments", "Abyss", "UncutGems", "LineageSupportGems", "Essences", "SoulCores", "Idols", "Runes",
    "Ritual", "Expedition", "Delirium", "Breach", "Verisium", "Forgemarks",
];

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    raw: HashMap<String, f64>,
    primary: String,
    #[serde(default)]
    images: HashMap<String, String>,
}

#[derive(Default, Clone)]
pub struct Prices {
    /// nazev (lowercase) -> hodnota v primarni mene poe.ninja
    pub raw: HashMap<String, f64>,
    pub primary: String,
    /// kolik primarni meny stoji 1 Exalted
    pub ex_value: Option<f64>,
    pub names: Vec<String>,
    /// nazev -> URL ikony
    pub images: HashMap<String, String>,
    pub etags: HashMap<String, String>,
    pub updated: Option<std::time::Instant>,
    /// 1 Chaos / 1 Divine v Ex (pro prepocet zobrazeni)
    pub chaos_ex: Option<f64>,
    pub div_ex: Option<f64>,
    pub convert: bool,
}

fn items_by_id(items: Option<&serde_json::Value>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Some(items) = items else { return out };
    let mut add = |id: Option<&str>, name: Option<&str>| {
        if let Some(id) = id {
            out.insert(id.to_string(), name.unwrap_or(id).to_string());
        }
    };
    match items {
        serde_json::Value::Array(a) => {
            for it in a {
                add(it.get("id").and_then(|v| v.as_str()), it.get("name").and_then(|v| v.as_str()));
            }
        }
        serde_json::Value::Object(o) => {
            for (k, it) in o {
                add(Some(it.get("id").and_then(|v| v.as_str()).unwrap_or(k)), it.get("name").and_then(|v| v.as_str()));
            }
        }
        _ => {}
    }
    out
}

/// -> (ceny, obrazky, primarni mena)
pub fn parse_overview(data: &serde_json::Value) -> (HashMap<String, f64>, HashMap<String, String>, String) {
    let core = data.get("core");
    let mut names = items_by_id(core.and_then(|c| c.get("items")));
    names.extend(items_by_id(data.get("items")));
    let mut out = HashMap::new();
    if let Some(lines) = data.get("lines").and_then(|l| l.as_array()) {
        for l in lines {
            let id = l.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let name = names.get(id).cloned().unwrap_or_else(|| id.to_string());
            if let Some(v) = l.get("primaryValue").and_then(|v| v.as_f64()) {
                if !name.is_empty() {
                    out.insert(name.to_lowercase(), v);
                }
            }
        }
    }
    let mut images = HashMap::new();
    for src in [core.and_then(|c| c.get("items")), data.get("items")] {
        if let Some(arr) = src.and_then(|v| v.as_array()) {
            for it in arr {
                if let (Some(n), Some(i)) = (it.get("name").and_then(|v| v.as_str()), it.get("image").and_then(|v| v.as_str())) {
                    images.insert(n.to_lowercase(), i.to_string());
                }
            }
        }
    }
    let primary = core.and_then(|c| c.get("primary")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    (out, images, primary)
}

pub fn user_agent(contact: &str) -> String {
    let c = contact.trim();
    if c.is_empty() {
        format!("poe2-price-overlay/{} (personal use)", crate::VERSION)
    } else {
        format!("poe2-price-overlay/{} (personal use; contact: {})", crate::VERSION, c)
    }
}

pub fn agent(contact: &str, secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(secs)))
        .user_agent(user_agent(contact))
        .http_status_as_error(false)
        .build()
        .into()
}

impl Prices {
    pub fn cache_path() -> std::path::PathBuf {
        crate::util::app_dir().join("prices_cache.json")
    }

    pub fn load_cache(&mut self) {
        if let Ok(t) = std::fs::read_to_string(Self::cache_path()) {
            if let Ok(c) = serde_json::from_str::<Cache>(&t) {
                self.set(c.raw, c.primary);
                self.images = c.images;
            }
        }
    }

    pub fn set(&mut self, raw: HashMap<String, f64>, primary: String) {
        self.ex_value = if primary.to_lowercase().contains("exalted") {
            Some(1.0)
        } else {
            raw.iter().find(|(k, _)| k.starts_with("exalted orb")).map(|(_, v)| *v)
        };
        self.raw = raw;
        self.primary = primary;
        let mut names: Vec<String> = self.raw.keys().cloned().collect();
        names.sort();
        self.names = names;
        self.chaos_ex = self.ex_of("chaos orb");
        self.div_ex = self.ex_of("divine orb");
    }

    /// Stahne ceny z poe.ninja (pozna se podle ETag, co se nezmenilo, preskoci). Vraci nazev ligy.
    pub fn refresh(&mut self, league: &str, contact: &str) -> anyhow::Result<String> {
        let ag = agent(contact, 20);
        let mut league = league.trim().to_string();
        if league.is_empty() {
            let j: serde_json::Value = ag.get(&format!("{BASE}/leagues")).call()?.body_mut().read_json()?;
            let list = match &j {
                serde_json::Value::Object(o) => o.values().find(|v| v.is_array()).cloned().unwrap_or_default(),
                other => other.clone(),
            };
            let first = list.get(0).ok_or_else(|| anyhow::anyhow!("poe.ninja nevratila zadnou ligu"))?;
            league = first
                .as_str()
                .map(|s| s.to_string())
                .or_else(|| first.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .or_else(|| first.get("name").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .ok_or_else(|| anyhow::anyhow!("nepodarilo se urcit ligu"))?;
        }
        let mut raw = self.raw.clone();
        let mut primary = self.primary.clone();
        for t in PRICE_TYPES {
            let mut req = ag.get(&format!("{BASE}/exchange/current/overview")).query("league", &league).query("type", t);
            if let Some(e) = self.etags.get(*t) {
                if !e.is_empty() {
                    req = req.header("If-None-Match", e);
                }
            }
            let mut resp = req.call()?;
            let st = resp.status().as_u16();
            if st == 304 {
                continue;
            }
            if st != 200 {
                crate::log!("[ceny] {t}: HTTP {st}");
                continue;
            }
            let etag = resp.headers().get("ETag").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let j: serde_json::Value = resp.body_mut().read_json()?;
            self.etags.insert(t.to_string(), etag);
            let (part, imgs, p) = parse_overview(&j);
            raw.extend(part);
            self.images.extend(imgs);
            if !p.is_empty() {
                primary = p;
            }
            std::thread::sleep(Duration::from_millis(700)); // slusnost k poe.ninja
        }
        // unikaty: jiny endpoint (stash/item), vice radku pro stejny nazev (varianty) -> bere se nejcastejsi (nejvic nabidek)
        for t in UNIQUE_TYPES {
            let mut req = ag.get(&format!("{STASH_BASE}/overview")).query("league", &league).query("type", t);
            if let Some(e) = self.etags.get(*t) {
                if !e.is_empty() {
                    req = req.header("If-None-Match", e);
                }
            }
            let Ok(mut resp) = req.call() else { continue };
            let st = resp.status().as_u16();
            if st == 304 {
                continue;
            }
            if st != 200 {
                crate::log!("[ceny] {t}: HTTP {st}");
                continue;
            }
            let etag = resp.headers().get("ETag").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            let Ok(j) = resp.body_mut().read_json::<serde_json::Value>() else { continue };
            self.etags.insert(t.to_string(), etag);
            let mut best: HashMap<String, (u64, f64)> = HashMap::new();
            for l in j.get("lines").and_then(|l| l.as_array()).into_iter().flatten() {
                let (Some(n), Some(v)) = (l.get("name").and_then(|v| v.as_str()), l.get("primaryValue").and_then(|v| v.as_f64())) else { continue };
                let lc = l.get("listingCount").and_then(|v| v.as_u64()).unwrap_or(0);
                let e = best.entry(n.to_lowercase()).or_insert((0, v));
                if lc >= e.0 {
                    *e = (lc, v);
                }
            }
            for (n, (_, v)) in best {
                raw.entry(n).or_insert(v); // menu (currency apod.) se neprepisuje
            }
            std::thread::sleep(Duration::from_millis(700));
        }
        self.set(raw, primary);
        self.updated = Some(std::time::Instant::now());
        let c = Cache { raw: self.raw.clone(), primary: self.primary.clone(), images: self.images.clone() };
        let _ = std::fs::write(Self::cache_path(), serde_json::to_string(&c)?);
        crate::log!("[ceny] liga={league}, polozek={}, primarni mena={}", self.raw.len(), self.primary);
        Ok(league)
    }

    pub fn ex_of(&self, name: &str) -> Option<f64> {
        let v = *self.raw.get(name)?;
        let ev = self.ex_value?;
        if ev > 0.0 {
            Some(v / ev)
        } else {
            None
        }
    }

    /// Hodnota v Ex -> text. Mensi nez 1 Chaos = Ex, mensi nez 1 Div = Chaos, jinak Div.
    pub fn money(&self, ex: f64) -> String {
        let (v, unit) = self.unit_of(ex);
        format!("{} {}", num(v), unit)
    }

    fn unit_of(&self, ex: f64) -> (f64, &'static str) {
        if self.convert {
            if let (Some(c), Some(d)) = (self.chaos_ex, self.div_ex) {
                if c > 0.0 && d > c {
                    if ex >= d {
                        return (ex / d, "Div");
                    }
                    if ex >= c {
                        return (ex / c, "Chaos");
                    }
                }
            }
        }
        (ex, "Ex")
    }

    /// "~a - b Unit" (rozsah pro stejne ikony s ruznymi nazvy)
    pub fn money_range(&self, lo: f64, hi: f64) -> String {
        let (a, ua) = self.unit_of(lo);
        let (b, ub) = self.unit_of(hi);
        if ua == ub {
            format!("~{} - {} {}", num(a), num(b), ua)
        } else {
            format!("~{} {} - {} {}", num(a), ua, num(b), ub)
        }
    }

    /// Text ceny pro Angie / tooltip. count > 1: "cena xN = celkem".
    pub fn fmt(&self, name: &str, count: u32) -> Option<String> {
        let Some(ex) = self.ex_of(name) else {
            let v = *self.raw.get(name)?;
            return Some(format!("{:.3} {}", v, self.primary));
        };
        if count <= 1 {
            return Some(self.money(ex));
        }
        Some(format!("{} x{} = {}", self.money(ex), count, self.money(ex * count as f64)))
    }
}

/// 2.15 / 21.4 / 507 / "1 903"; nuly na konci se zahodi.
pub fn num(x: f64) -> String {
    let s = if x < 10.0 {
        format!("{:.2}", x)
    } else if x < 100.0 {
        format!("{:.1}", x)
    } else {
        let r = x.round() as i64;
        let digits = r.abs().to_string();
        let mut out = String::new();
        for (i, c) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                out.push(' ');
            }
            out.push(c);
        }
        return if r < 0 { format!("-{out}") } else { out };
    };
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nums() {
        assert_eq!(num(1.0), "1");
        assert_eq!(num(0.85), "0.85");
        assert_eq!(num(9.4), "9.4");
        assert_eq!(num(21.43), "21.4");
        assert_eq!(num(507.2), "507");
        assert_eq!(num(1903.4), "1 903");
    }
    #[test]
    fn units() {
        let mut p = Prices { chaos_ex: Some(12.0), div_ex: Some(300.0), convert: true, ..Default::default() };
        assert_eq!(p.money(0.85), "0.85 Ex");
        assert_eq!(p.money(640.0), "2.13 Div");
        assert_eq!(p.money(52.0 * 12.0 / 12.0 * 4.0), "17.3 Chaos");
        p.convert = false;
        assert_eq!(p.money(640.0), "640 Ex");
    }
}
