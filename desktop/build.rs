fn main() {
    println!("cargo:rerun-if-env-changed=AETHERFLOW_NATIVE_RELEASE_VERSION");
    if let Ok(version) = std::env::var("AETHERFLOW_NATIVE_RELEASE_VERSION") {
        let fields = version.split('.').collect::<Vec<_>>();
        assert!(version.len() <= 32 && fields.len() == 3 && fields.iter().all(|s| {
            !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) &&
                (*s == "0" || !s.starts_with('0')) && s.parse::<u16>().is_ok()
        }), "Invalid native installed release version");
        println!("cargo:rustc-env=AETHERFLOW_NATIVE_INSTALLED_VERSION={version}");
    }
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
