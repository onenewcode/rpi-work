fn main() {
    let desktop_manifest = "../work-desktop/Cargo.toml";
    println!("cargo:rerun-if-changed={desktop_manifest}");
    let manifest = std::fs::read_to_string(desktop_manifest).expect("read desktop Cargo manifest");
    let version = manifest
        .lines()
        .find_map(|line| line.strip_prefix("version = \"")?.strip_suffix('"'))
        .expect("desktop package version");
    println!("cargo:rustc-env=RPI_WORK_DESKTOP_VERSION={version}");
}
