//! The app carries the version of the repository, not of its crate.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let file = std::path::Path::new("../../VERSION");
    let stated = std::fs::read_to_string(file)
        .ok()
        .map(|text| text.trim().to_owned())
        .filter(|version| !version.is_empty());
    if file.exists() {
        println!("cargo:rerun-if-changed={}", file.display());
    }
    let version =
        stated.unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").expect("cargo sets it"));
    println!("cargo:rustc-env=KWISPR_VERSION={version}");
}
