//! With `transcribe-cpp`, gathers the native libraries `kwispr-engine` needs into
//! `<target>/<profile>/engine-lib`, under the names the loader asks for, for the installer.

use std::{env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let Some(libraries) = env::var_os("DEP_TRANSCRIBE_CPP_RUNTIME_DIR") else {
        return;
    };
    let out = env::var_os("OUT_DIR").expect("cargo sets OUT_DIR");
    let Some(profile) = Path::new(&out)
        .ancestors()
        .find(|p| p.ends_with("build"))
        .and_then(Path::parent)
    else {
        panic!("cannot tell the profile directory from {out:?}");
    };
    let to = profile.join("engine-lib");
    let _ = fs::remove_dir_all(&to);
    fs::create_dir_all(&to).expect("engine-lib");
    for entry in fs::read_dir(libraries).expect("the built libraries") {
        let entry = entry.expect("a directory entry");
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let link = entry.file_type().expect("a file type").is_symlink();
        // A SONAME is the versioned link; a backend module is a plain file.
        if (text.contains(".so.") && link) || (text.ends_with(".so") && !link) {
            fs::copy(entry.path(), to.join(&name)).expect("copy a library");
        }
    }
}
