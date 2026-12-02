// Si assets/musique.mp3 (ou .wav) existe, elle est intégrée dans l'installateur.
use std::{env, fs, path::PathBuf};
fn main() {
    println!("cargo:rerun-if-changed=assets");
    // Icône et informations de version inscrites dans le .exe Windows.
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/logo/coconoyau.ico");
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/logo/coconoyau.ico")
            .set("ProductName", "CocoNoyau")
            .set("FileDescription", "Installateur CocoNoyau");
        res.compile().expect("icone Windows");
    }
    let root = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets");
    let found = ["mp3", "wav"].iter().map(|e| (root.join(format!("musique.{e}")), *e)).find(|(p, _)| p.is_file());
    let code = match found {
        Some((p, e)) => format!("pub const EMBEDDED: Option<(&str, &[u8])> = Some((\"{e}\", include_bytes!({:?})));\n", p),
        None => "pub const EMBEDDED: Option<(&str, &[u8])> = None;\n".into(),
    };
    fs::write(PathBuf::from(env::var("OUT_DIR").unwrap()).join("music.rs"), code).unwrap();
}
