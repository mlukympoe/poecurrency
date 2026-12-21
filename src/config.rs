use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Nastaveni ulozene v settings.json vedle programu. Meni se oknem Nastaveni (ikona u hodin).
/// Klavesy: "F6", "X", "CTRL+F6", "ALT+Q", "XBUTTON1" (bocni tlacitko mysi), "MBUTTON" (kolecko).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// 1 stisk = 1 sken tooltipu pod kurzorem
    pub hotkey_tooltip: String,
    /// 1 stisk = hromadne ceny (stash, inventar, okno Angie)
    pub hotkey_list: String,
    /// vypnout / zapnout program
    pub hotkey_pause: String,
    /// ukoncit program
    pub hotkey_quit: String,
    /// po kolika sekundach stitky samy zmizi
    pub badge_seconds: f32,
    /// liga z poe.ninja; prazdne = aktualni challenge liga
    pub league: String,
    /// kontakt pro poe.ninja v User-Agent (nepovinne)
    pub contact: String,
    /// automaticky kontrolovat aktualizace programu (kazdych 30 minut)
    pub auto_update: bool,
    /// prevadet velke castky: Ex -> Chaos -> Div
    pub convert_units: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hotkey_tooltip: "F6".into(),
            hotkey_list: "F7".into(),
            hotkey_pause: "F8".into(),
            hotkey_quit: "F10".into(),
            badge_seconds: 8.0,
            league: String::new(),
            contact: String::new(),
            auto_update: true,
            convert_units: true,
        }
    }
}

pub fn path() -> PathBuf {
    crate::util::app_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        match std::fs::read_to_string(path()) {
            Ok(t) => serde_json::from_str(&t).unwrap_or_default(),
            Err(_) => {
                let s = Settings::default();
                let _ = s.save();
                s
            }
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        std::fs::write(path(), serde_json::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn modified() -> Option<std::time::SystemTime> {
        std::fs::metadata(path()).and_then(|m| m.modified()).ok()
    }
}
