//! Hledani nazvu itemu v textu z OCR (shoda presna i priblizna, podobne jako Python difflib).
use regex::Regex;
use std::sync::OnceLock;

pub const MATCH_CUTOFF: f32 = 0.86;
/// nazvy, ktere se nemaji nikdy zobrazovat (napr. nazev zony na mape)
pub const STOP_NAMES: &[&str] = &["verisium"];
const ROMAN: &[&str] = &["i", "ii", "iii", "iv", "v", "il", "ll", "l", "lll"];

fn re_count() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"^\W*\d+\s*x\s+").unwrap())
}
fn re_junk() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"[^a-z0-9'.()…-]+").unwrap())
}

pub fn norm(s: &str) -> String {
    let s = s.to_lowercase().replace('’', "'").replace('`', "'");
    let s = re_count().replace(&s, "").to_string();
    re_junk().replace_all(&s, " ").trim().to_string()
}

// ---------------------------------------------------------------- difflib ratio
fn longest(a: &[char], b: &[char], alo: usize, ahi: usize, blo: usize, bhi: usize) -> (usize, usize, usize) {
    let (mut besti, mut bestj, mut bestk) = (alo, blo, 0usize);
    let mut prev = vec![0usize; bhi - blo + 1];
    for i in alo..ahi {
        let mut cur = vec![0usize; bhi - blo + 1];
        for j in blo..bhi {
            if a[i] == b[j] {
                let k = prev[j - blo] + 1;
                cur[j - blo + 1] = k;
                if k > bestk {
                    besti = i + 1 - k;
                    bestj = j + 1 - k;
                    bestk = k;
                }
            }
        }
        prev = cur;
    }
    (besti, bestj, bestk)
}

fn matches(a: &[char], b: &[char], alo: usize, ahi: usize, blo: usize, bhi: usize) -> usize {
    if alo >= ahi || blo >= bhi {
        return 0;
    }
    let (i, j, k) = longest(a, b, alo, ahi, blo, bhi);
    if k == 0 {
        return 0;
    }
    k + matches(a, b, alo, i, blo, j) + matches(a, b, i + k, ahi, j + k, bhi)
}

pub fn ratio(a: &str, b: &str) -> f32 {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    ratio_c(&a, &b)
}

fn ratio_c(a: &[char], b: &[char]) -> f32 {
    let t = a.len() + b.len();
    if t == 0 {
        return 1.0;
    }
    2.0 * matches(a, b, 0, a.len(), 0, b.len()) as f32 / t as f32
}

fn quick_ratio(a: &[char], b: &[char]) -> f32 {
    let t = a.len() + b.len();
    if t == 0 {
        return 1.0;
    }
    let mut counts = std::collections::HashMap::<char, i32>::new();
    for &c in b {
        *counts.entry(c).or_insert(0) += 1;
    }
    let mut m = 0;
    for &c in a {
        let e = counts.entry(c).or_insert(0);
        if *e > 0 {
            m += 1;
        }
        *e -= 1;
    }
    2.0 * m as f32 / t as f32
}

/// Jako difflib.get_close_matches(word, names, 3, cutoff): nejlepsi 3 shody s ratio >= cutoff.
fn close_matches<'a>(word: &str, names: &'a [String], cutoff: f32) -> Vec<(f32, &'a String)> {
    let w: Vec<char> = word.chars().collect();
    let mut out: Vec<(f32, &String)> = Vec::new();
    for n in names {
        let nc: Vec<char> = n.chars().collect();
        let t = (w.len() + nc.len()) as f32;
        if t > 0.0 && 2.0 * (w.len().min(nc.len()) as f32) / t < cutoff {
            continue;
        }
        if quick_ratio(&w, &nc) < cutoff {
            continue;
        }
        let r = ratio_c(&w, &nc);
        if r >= cutoff {
            out.push((r, n));
        }
    }
    out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap().then_with(|| b.1.cmp(a.1)));
    out.truncate(3);
    out
}

/// Najde nazev v textu z OCR. Snese sum z ikon / poctu kusu na zacatku a rimske cislice (II, III).
/// Vraci (nazev, skore); skore >= 1.0 = presna shoda.
pub fn match_name(text: &str, names: &[String], cutoff: f32) -> Option<(String, f32)> {
    let t = norm(text);
    let trunc = t.ends_with("...") || t.ends_with('…');
    let t = t.trim_end_matches(|c| c == '.' || c == '…' || c == ' ').to_string();
    let toks: Vec<&str> = t.split_whitespace().filter(|w| !ROMAN.contains(w)).collect();
    let clean = toks.join(" ");
    if clean.chars().count() < 5 {
        return None;
    }
    let padded = format!(" {} ", clean);
    // 1) presny nazev uvnitr textu (nejdelsi vyhrava)
    let mut best: Option<&String> = None;
    for n in names {
        if STOP_NAMES.contains(&n.as_str()) {
            continue;
        }
        if padded.contains(&format!(" {} ", n)) && (n.contains(' ') || *n == clean) {
            if best.map_or(true, |b| n.chars().count() > b.chars().count()) {
                best = Some(n);
            }
        }
    }
    if let Some(b) = best {
        return Some((b.clone(), 1.0 + 0.01 * b.chars().count() as f32));
    }
    // 2) priblizna shoda; zkusi i bez 1-2 uvodnich "smeti" slov
    let pool: Vec<String> = names.iter().filter(|n| !STOP_NAMES.contains(&n.as_str())).cloned().collect();
    let mut best: Option<String> = None;
    let mut best_r = cutoff;
    for k in 0..toks.len().min(3) {
        let v = toks[k..].join(" ");
        if v.chars().count() < 5 {
            break;
        }
        if trunc {
            let vc: Vec<char> = v.chars().collect();
            for n in &pool {
                let nc: Vec<char> = n.chars().take(vc.len()).collect();
                let r = ratio_c(&vc, &nc);
                if r >= best_r {
                    best = Some(n.clone());
                    best_r = r;
                }
            }
        } else {
            for (_, n) in close_matches(&v, &pool, cutoff) {
                let r = ratio(&v, n);
                if r >= best_r {
                    best = Some(n.clone());
                    best_r = r;
                }
            }
        }
        if best.is_some() {
            break;
        }
    }
    best.map(|b| (b, best_r))
}
