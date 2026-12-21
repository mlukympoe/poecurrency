fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/alchemy.ico");
        res.set("ProductName", "PoE2 Price Overlay");
        res.set("FileDescription", "PoE2 Price Overlay");
        if let Err(e) = res.compile() {
            println!("cargo:warning=ikona exe se nepodarila vlozit: {e}");
        }
    }
    println!("cargo:rerun-if-changed=assets/alchemy.ico");
}
