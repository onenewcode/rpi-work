fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    println!("cargo:rerun-if-env-changed=RPI_WORK_BUNDLED_NODE");
    let source = std::env::var_os("RPI_WORK_BUNDLED_NODE").map(std::path::PathBuf::from);
    let binding = if let Some(source) = source {
        println!("cargo:rerun-if-changed={}", source.display());
        std::fs::copy(source, out.join("work-node-extension"))
            .expect("stage the bundled Work node extension");
        "Some(include_bytes!(\"work-node-extension\"))"
    } else {
        "None"
    };
    std::fs::write(
        out.join("work-node.rs"),
        format!("const BUNDLED_NODE: Option<&[u8]> = {binding};\n"),
    )
    .expect("stage Work node extension binding");
    println!("cargo:rerun-if-changed=src/browser_mac.m");
    println!("cargo:rerun-if-changed=src/macos.m");
    println!("cargo:rerun-if-changed=src/qr_mac.m");
    let target = std::env::var("CARGO_CFG_TARGET_OS");
    if target.as_deref() == Ok("windows") {
        let version = env!("CARGO_PKG_VERSION");
        let numeric = format!(
            "{},{},{},0",
            env!("CARGO_PKG_VERSION_MAJOR"),
            env!("CARGO_PKG_VERSION_MINOR"),
            env!("CARGO_PKG_VERSION_PATCH")
        );
        println!("cargo:rerun-if-changed=src/windows.rc");
        println!("cargo:rerun-if-changed=../../assets/branding/rpi.ico");
        let resource = out.join("windows.rc");
        std::fs::copy("src/windows.rc", &resource).expect("stage Windows resource script");
        std::fs::copy("../../assets/branding/rpi.ico", out.join("rpi.ico"))
            .expect("stage RpiWork icon");
        std::fs::write(
            out.join("work-version.h"),
            format!(
                "#define WORK_VERSION_NUMERIC {numeric}\n#define WORK_VERSION_STRING \"{version}\"\n"
            ),
        )
        .expect("stage RpiWork version");
        embed_resource::compile_for(resource, ["work-desktop"], embed_resource::NONE)
            .manifest_required()
            .expect("embed RpiWork Windows icon and version information");
    }
    if target.as_deref() == Ok("macos") {
        let mut compiler = cc::Build::new();
        compiler
            .files(["src/browser_mac.m", "src/macos.m", "src/qr_mac.m"])
            .flag("-fobjc-arc");
        if std::env::var_os("MACOSX_DEPLOYMENT_TARGET").is_none() {
            compiler.flag("-mmacosx-version-min=11.0");
        }
        compiler.compile("work_desktop_browser");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        println!("cargo:rustc-link-lib=framework=ImageIO");
        println!("cargo:rustc-link-lib=framework=Vision");
        println!("cargo:rustc-link-lib=framework=WebKit");
    }
}
