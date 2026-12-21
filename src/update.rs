//! Automaticka aktualizace: kazdych 30 minut se zepta GitHubu na nejnovejsi release; je-li novejsi,
//! stahne PoE2PriceOverlay.exe, vymeni se za bezici program a restartuje se.
use crate::Shared;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const CHECK_EVERY_S: u64 = 30 * 60;
const ASSET: &str = "PoE2PriceOverlay.exe";

fn parse_ver(v: &str) -> Vec<u32> {
    v.trim().trim_start_matches(|c| c == 'v' || c == 'V').split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn is_newer(remote: &str, local: &str) -> bool {
    let (mut a, mut b) = (parse_ver(remote), parse_ver(local));
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    a > b
}

/// Smaze zbytek po predchozi aktualizaci (stary exe pojmenovany *.old).
pub fn cleanup_old() {
    if let Ok(exe) = std::env::current_exe() {
        let old = exe.with_extension("old");
        for _ in 0..10 {
            if !old.exists() || std::fs::remove_file(&old).is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        let _ = std::fs::remove_file(exe.with_extension("new"));
    }
}

/// Vraci text se stavem. Pri nalezeni nove verze ji nainstaluje a vyzada restart.
pub fn check(sh: &Arc<Shared>) -> anyhow::Result<String> {
    let contact = sh.settings.lock().unwrap().contact.clone();
    let ag = crate::prices::agent(&contact, 60);
    let url = format!("https://api.github.com/repos/{}/releases/latest", crate::REPO);
    let mut r = ag.get(&url).header("Accept", "application/vnd.github+json").call()?;
    if r.status().as_u16() != 200 {
        anyhow::bail!("GitHub vratil HTTP {}", r.status().as_u16());
    }
    let j: serde_json::Value = r.body_mut().read_json()?;
    let tag = j.get("tag_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if tag.is_empty() {
        anyhow::bail!("release nema tag");
    }
    if !is_newer(&tag, crate::VERSION) {
        return Ok(format!("Aktuální verze ({})", crate::VERSION));
    }
    let asset = j
        .get("assets")
        .and_then(|a| a.as_array())
        .and_then(|a| a.iter().find(|x| x.get("name").and_then(|n| n.as_str()) == Some(ASSET)))
        .ok_or_else(|| anyhow::anyhow!("release {tag} neobsahuje {ASSET}"))?;
    let dl = asset.get("browser_download_url").and_then(|v| v.as_str()).ok_or_else(|| anyhow::anyhow!("chybi URL"))?;
    let size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
    crate::log!("[update] stahuji {tag} ({size} B)");
    let mut resp = ag.get(dl).call()?;
    if resp.status().as_u16() != 200 {
        anyhow::bail!("stazeni: HTTP {}", resp.status().as_u16());
    }
    let bytes = resp.body_mut().with_config().limit(200 * 1024 * 1024).read_to_vec()?;
    if (size > 0 && bytes.len() as u64 != size) || bytes.len() < 100_000 || &bytes[..2] != b"MZ" {
        anyhow::bail!("stazeny soubor je poskozeny");
    }
    let exe = std::env::current_exe()?;
    let new = exe.with_extension("new");
    let old = exe.with_extension("old");
    std::fs::write(&new, &bytes)?;
    let _ = std::fs::remove_file(&old);
    std::fs::rename(&exe, &old)?; // bezici exe jde premenovat
    if let Err(e) = std::fs::rename(&new, &exe) {
        let _ = std::fs::rename(&old, &exe); // vratit zpet
        anyhow::bail!("nahrazeni selhalo: {e}");
    }
    crate::log!("[update] nainstalovano {tag}, restartuji");
    sh.restart.store(true, Ordering::SeqCst);
    Ok(format!("Nainstalována verze {tag}"))
}

pub fn spawn_updater(sh: Arc<Shared>) {
    std::thread::spawn(move || {
        if sh.sleep(20, Some(&sh.update_now)) {
            return;
        }
        let mut manual = false;
        loop {
            let auto = sh.settings.lock().unwrap().auto_update;
            if auto || manual {
                let msg = match check(&sh) {
                    Ok(m) => m,
                    Err(e) => {
                        crate::log!("[update] chyba: {e}");
                        format!("Kontrola selhala: {e}")
                    }
                };
                *sh.update_msg.lock().unwrap() = msg;
                if sh.restart.load(Ordering::SeqCst) {
                    #[cfg(windows)]
                    crate::win::request_quit(&sh);
                    return;
                }
            }
            // spi 30 min; rucni pozadavek (menu / nastaveni) vzbudi hned
            let mut left = CHECK_EVERY_S;
            manual = false;
            while left > 0 {
                if sh.quit.load(Ordering::SeqCst) {
                    return;
                }
                if sh.update_now.swap(false, Ordering::SeqCst) {
                    manual = true;
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
                left -= 1;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        assert!(is_newer("v0.1.10", "0.1.9"));
        assert!(!is_newer("v0.1.9", "0.1.9"));
        assert!(!is_newer("0.1.8", "0.1.9"));
        assert!(is_newer("1.0", "0.9.9"));
    }
}
