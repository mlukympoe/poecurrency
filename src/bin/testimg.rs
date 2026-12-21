//! testimg <snimek.png> [--debug]  -> vypise, co by se zobrazilo (stash / tooltip / seznam). Ceny z prices_cache.json
//! vedle programu (nebo se stahnou), ikony z ninja_icons vedle programu.
use poe2ov::{prices::Prices, scan, stash};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let path = args.get(1).expect("pouziti: testimg snimek.png [--debug] [--convert]");
    let debug = args.iter().any(|a| a == "--debug");
    let mut prices = Prices::default();
    prices.load_cache();
    if prices.names.is_empty() {
        prices.refresh("", "").expect("stazeni cen");
    }
    prices.convert = !args.iter().any(|a| a == "--noconvert");
    let img = image::open(path).expect("obrazek").to_rgb8();
    let bank = stash::IconBank::new();
    bank.build(&prices.images);
    let t = std::time::Instant::now();
    let st = stash::scan_stash(&img, 0, 0, &prices, &bank, debug);
    println!("--- stash ({:.2} s):", t.elapsed().as_secs_f32());
    match st {
        None => println!("ikony nejsou pripravene"),
        Some(v) => {
            println!("{} cen", v.len());
            for b in v {
                println!("  {:>5},{:>5}  {}", b.x, b.y, b.text);
            }
        }
    }
    if args.iter().any(|a| a == "--ocr") {
        let t = std::time::Instant::now();
        let tip = scan::scan_tooltip(&img, 0, 0, &prices, debug, None);
        println!("--- tooltip ({:.2} s): {:?}", t.elapsed().as_secs_f32(), tip.map(|b| b.text));
        let t = std::time::Instant::now();
        let list = scan::scan_list(&img, 0, 0, &prices, debug);
        println!("--- seznam ({:.2} s): {} cen", t.elapsed().as_secs_f32(), list.len());
        for b in list {
            println!("  {:>5},{:>5}  {}", b.x, b.y, b.text);
        }
    }
}
