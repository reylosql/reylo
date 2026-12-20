//! The engine's version, read from the repository's manifest, which every release sets.
fn main() {
    let manifest = std::fs::read_to_string("../Cargo.toml").expect("the repository's Cargo.toml");
    let version = manifest.lines().skip_while(|l| *l != "[workspace.package]").find_map(|l| l.strip_prefix("version = \"")?.strip_suffix('"')).expect("the workspace's version");
    println!("cargo:rustc-env=REYLO_VERSION={version}");
    println!("cargo:rerun-if-changed=../Cargo.toml");
}
