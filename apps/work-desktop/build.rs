fn main() {
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    println!("cargo:rerun-if-changed=src/browser_mac.m");
    println!("cargo:rerun-if-changed=src/plugins/panel_mac.m");
    println!("cargo:rerun-if-changed=src/macos.m");
    println!("cargo:rerun-if-changed=src/qr_mac.m");
    let target = std::env::var("CARGO_CFG_TARGET_OS");
    embed_agent_extension(&out, target.as_deref().expect("Cargo target OS"));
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
            .expect("stage WorkrPi icon");
        std::fs::write(
            out.join("work-version.h"),
            format!(
                "#define WORK_VERSION_NUMERIC {numeric}\n#define WORK_VERSION_STRING \"{version}\"\n"
            ),
        )
        .expect("stage WorkrPi version");
        embed_resource::compile_for(resource, ["work-desktop"], embed_resource::NONE)
            .manifest_required()
            .expect("embed WorkrPi Windows icon and version information");
    }
    if target.as_deref() == Ok("macos") {
        let mut compiler = cc::Build::new();
        compiler
            .files([
                "src/browser_mac.m",
                "src/macos.m",
                "src/plugins/panel_mac.m",
                "src/qr_mac.m",
            ])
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

fn embed_agent_extension(out: &std::path::Path, os: &str) {
    for path in [
        "Cargo.lock",
        "agent-extension/Cargo.toml",
        "agent-extension/src",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    let target = std::env::var("TARGET").expect("Cargo target triple");
    // Keep the nested Cargo lock separate. On Windows use a short path so
    // MSVC can open linker inputs even when the desktop OUT_DIR is deeply nested.
    let temporary = (os == "windows").then(|| {
        tempfile::Builder::new()
            .prefix("rpi-")
            .tempdir()
            .expect("create Windows agent extension build directory")
    });
    let build = temporary.as_ref().map_or_else(
        || out.join("agent-extension-target"),
        |directory| directory.path().to_owned(),
    );
    let status = std::process::Command::new(std::env::var_os("CARGO").expect("Cargo executable"))
        .args([
            "build",
            "--locked",
            "--release",
            "--manifest-path",
            "agent-extension/Cargo.toml",
            "--target",
        ])
        .arg(&target)
        .arg("--target-dir")
        .arg(&build)
        .env("CARGO_BUILD_BUILD_DIR", build.join("build"))
        .status()
        .expect("start Cargo to build the desktop agent extension");
    assert!(
        status.success(),
        "failed to build the desktop agent extension"
    );
    let library = match os {
        "windows" => "work_desktop_agent.dll",
        "macos" => "libwork_desktop_agent.dylib",
        _ => "libwork_desktop_agent.so",
    };
    let embedded = out.join(library);
    std::fs::copy(build.join(target).join("release").join(library), &embedded)
        .expect("stage the desktop agent extension for embedding");
    println!(
        "cargo:rustc-env=RPI_WORK_DESKTOP_AGENT={}",
        embedded.display()
    );
}
