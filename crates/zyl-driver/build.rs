fn main() {
    let target = std::env::var("TARGET").expect("cargo always sets TARGET");
    println!("cargo:rustc-env=ZYL_TARGET={target}");

    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let version = std::process::Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=ZYL_RUSTC_VERSION={version}");
    println!("cargo:rerun-if-changed=build.rs");

    stage_runtime_archive();
}

/// Copy the zyl-runtime static archive next to the `zyl` binary so
/// `zyl build`/`zyl run` can find it without a toolchain on PATH. The
/// runtime is a build-dependency, so cargo has just built it; its archive
/// lands in the profile's deps directory (MSVC) or profile root (GNU).
fn stage_runtime_archive() {
    let out_dir = std::env::var("OUT_DIR").unwrap_or_default();
    let profile = std::path::Path::new(&out_dir)
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .and_then(std::path::Path::parent);
    let Some(profile) = profile else {
        return;
    };
    let names = ["libzyl_runtime.a", "zyl_runtime.lib"];
    let mut found: Option<std::path::PathBuf> = None;
    for name in names {
        let direct = profile.join(name);
        if direct.is_file() {
            found = Some(direct);
            break;
        }
        let in_deps = profile.join("deps").join(name);
        if in_deps.is_file() {
            found = Some(in_deps);
            break;
        }
    }
    if let Some(source) = found {
        let dest = profile.join(source.file_name().expect("archive name"));
        if source != dest {
            let _ = std::fs::copy(&source, &dest);
        }
    }
}
