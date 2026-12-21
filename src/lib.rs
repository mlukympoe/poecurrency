//! PoE2 price overlay: snimek obrazovky -> rozpoznani itemu (OCR / ikony) -> cena z poe.ninja.
//! Do hry nic neposila, nesahá do pameti, nenapodobuje klavesy ani mys.
pub mod config;
pub mod ocr;
pub mod prices;
pub mod scan;
pub mod stash;
pub mod textmatch;
pub mod update;
pub mod util;
#[cfg(windows)]
pub mod win;

/// Verze programu; pri buildu v CI se nastavuje promennou APP_VERSION (cislo release).
pub const VERSION: &str = match option_env!("APP_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};
/// GitHub repozitar, ze ktereho se stahuji aktualizace.
pub const REPO: &str = "mlukympoe/poecurrency";

/// Stitek, ktery se vykresli pres obrazovku.
#[derive(Clone, Debug)]
pub struct Badge {
    pub x: i32,
    pub y: i32,
    pub text: String,
    /// mensi pismo (stash, seznamy)
    pub small: bool,
    /// x je pravy okraj stitku (jinak levy)
    pub right: bool,
    /// x je stred stitku (stash: stitek presne pod polickem, nikdy sirsi nez policko)
    pub center: bool,
}

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// Sdileny stav programu (vlakna: skener, ceny, aktualizace, okno).
pub struct Shared {
    pub settings: Mutex<config::Settings>,
    pub prices: RwLock<prices::Prices>,
    pub bank: stash::IconBank,
    pub badges: Mutex<Vec<Badge>>,
    pub paused: AtomicBool,
    pub quit: AtomicBool,
    /// po ukonceni spustit program znovu (po aktualizaci)
    pub restart: AtomicBool,
    /// HWND overlay okna
    pub overlay: AtomicIsize,
    /// ceny znovu stahnout hned (zmena ligy v nastaveni)
    pub refresh_now: AtomicBool,
    /// uzivatel chce zkontrolovat aktualizace hned
    pub update_now: AtomicBool,
    /// posledni stav aktualizaci (zobrazuje se v nastaveni)
    pub update_msg: Mutex<String>,
}

impl Shared {
    pub fn new(settings: config::Settings, prices: prices::Prices) -> Arc<Shared> {
        Arc::new(Shared {
            settings: Mutex::new(settings),
            prices: RwLock::new(prices),
            bank: stash::IconBank::new(),
            badges: Mutex::new(vec![]),
            paused: AtomicBool::new(false),
            quit: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            overlay: AtomicIsize::new(0),
            refresh_now: AtomicBool::new(false),
            update_now: AtomicBool::new(false),
            update_msg: Mutex::new(String::new()),
        })
    }

    /// Spi `secs` sekund; vraci true, kdyz se mezitim ma ukoncit (nebo je `wake` vzbuzeno).
    pub fn sleep(&self, secs: u64, wake: Option<&AtomicBool>) -> bool {
        for _ in 0..secs {
            if self.quit.load(Ordering::SeqCst) {
                return true;
            }
            if let Some(w) = wake {
                if w.swap(false, Ordering::SeqCst) {
                    return false;
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        false
    }
}

pub const PRICE_REFRESH_S: u64 = 30 * 60; // poe.ninja se obnovuje cca hodinu, nepinkej castejs

/// Vlakno: ceny z poe.ninja kazdych 30 min + stazeni / nacteni ikon.
pub fn spawn_price_thread(sh: Arc<Shared>) {
    std::thread::spawn(move || {
        // ikony z predchoziho behu nacist hned, nemusi se cekat na ceny
        let (imgs, contact) = (sh.prices.read().unwrap().images.clone(), sh.settings.lock().unwrap().contact.clone());
        if !imgs.is_empty() {
            sh.bank.sync(imgs, contact);
        }
        loop {
            let (league, contact) = {
                let s = sh.settings.lock().unwrap();
                (s.league.clone(), s.contact.clone())
            };
            let mut p = sh.prices.read().unwrap().clone();
            let wait = match p.refresh(&league, &contact) {
                Ok(_) => {
                    let imgs = p.images.clone();
                    *sh.prices.write().unwrap() = p;
                    sh.bank.sync(imgs, contact);
                    PRICE_REFRESH_S
                }
                Err(e) => {
                    log!("[ceny] chyba: {e}");
                    60
                }
            };
            if sh.sleep(wait, Some(&sh.refresh_now)) {
                return;
            }
        }
    });
}

impl Badge {
    pub fn new(x: i32, y: i32, text: impl Into<String>) -> Self {
        Badge { x, y, text: text.into(), small: false, right: false, center: false }
    }
}
