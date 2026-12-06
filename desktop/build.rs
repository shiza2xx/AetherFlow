fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=assets/aetherflow.rc");
        println!("cargo:rerun-if-changed=assets/AetherFlow-ANSI.ico");
        embed_resource::compile("assets/aetherflow.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("compile the preview's Windows icon resource");
    }
    let path = "../app/src/renderer/assets/fonts/obel-mono/ObelMono-VF.woff2";
    println!("cargo:rerun-if-changed={path}");
    let woff = std::fs::read(path).expect("Obel Mono in the existing AetherFlow source tree");
    let ttf = woff2_patched::convert_woff2_to_ttf(&mut std::io::Cursor::new(woff))
        .expect("decode the existing AetherFlow font to OpenType");
    std::fs::write(
        std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"))
            .join("ObelMono-VF.ttf"),
        ttf,
    )
    .expect("write OpenType font");
}
