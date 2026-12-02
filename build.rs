use std::env;
fn main() {
    // Icône et informations de version inscrites dans le .exe Windows.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/coconoyau.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/coconoyau.ico")
            .set("ProductName", "CocoNoyau")
            .set("FileDescription", "CocoNoyau");
        res.compile().expect("icone Windows");
    }
}
