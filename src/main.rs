#![windows_subsystem = "windows"]
//! PoE2 Price Overlay: bezi na pozadi, ikona alchemy orbu u hodin. Klavesy a dalsi nastaveni v okne Nastaveni.
use poe2ov::{config::Settings, log, prices::Prices, scan, update, util, win, Shared};

fn main() {
    util::trim_log();
    let args: Vec<String> = std::env::args().collect();
    let restarted = args.iter().any(|a| a == "--restarted");
    log!("=== start v{}", poe2ov::VERSION);
    update::cleanup_old();

    let settings = Settings::load();
    let mut prices = Prices::default();
    prices.load_cache();
    let sh = Shared::new(settings, prices);

    poe2ov::spawn_price_thread(sh.clone());
    update::spawn_updater(sh.clone());
    let s2 = sh.clone();
    std::thread::spawn(move || scan::run_scanner(s2));

    let show_settings = args.iter().any(|a| a == "--settings");
    let restart = win::run(sh, restarted, show_settings);
    if restart {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--restarted").spawn();
        }
    }
    log!("=== konec");
    std::process::exit(0); // zadne vlakno ani podproces nesmi zustat bezet
}
