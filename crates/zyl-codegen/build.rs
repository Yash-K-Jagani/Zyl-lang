//! Locate the pinned LLVM-C library, link it, and put the shared library
//! beside the build artifacts so `zyl` runs without a toolchain on `PATH`.
//!
//! LLVM distributions on Windows do not ship `llvm-config`, so `llvm-sys`
//! cannot be used there. The C API is small enough to bind by hand, and this
//! script knows how Windows, Scoop and Debian-style layouts are arranged.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../../LLVM_VERSION");
    println!("cargo:rerun-if-env-changed=ZYL_LLVM_DIR");
    println!("cargo:rerun-if-env-changed=ZYL_LLVM_CONFIG");

    let pin = read_pin();
    println!("cargo:rustc-env=ZYL_LLVM_PIN={pin}");

    if env::var_os("CARGO_FEATURE_LLVM").is_none() {
        return;
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        link_windows(&pin);
    } else {
        link_unix(&pin);
    }
}

fn read_pin() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../LLVM_VERSION");
    let raw = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    let pin = raw.trim().to_string();
    assert!(
        !pin.is_empty() && pin.chars().all(|ch| ch.is_ascii_digit()),
        "LLVM_VERSION must contain a major version number, found `{pin}`"
    );
    pin
}

fn link_windows(pin: &str) {
    let root = find_windows_root(pin).unwrap_or_else(|| {
        panic!(
            "LLVM {pin} development files not found.\n\
             Install LLVM (with `LLVM-C.lib` and `LLVM-C.dll`) or set \
             `ZYL_LLVM_DIR` to the LLVM prefix, for example \
             `C:\\Program Files\\LLVM`."
        )
    });

    let lib_dir = if root.join("lib/LLVM-C.lib").is_file() {
        root.join("lib")
    } else {
        root.clone()
    };
    let dll = [
        root.join("bin/LLVM-C.dll"),
        root.join("LLVM-C.dll"),
        lib_dir.join("LLVM-C.dll"),
    ]
    .into_iter()
    .find(|path| path.is_file())
    .unwrap_or_else(|| {
        panic!(
            "found LLVM at {} but no LLVM-C.dll; set ZYL_LLVM_DIR to a full LLVM install",
            root.display()
        )
    });

    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    println!("cargo:rustc-link-lib=dylib=LLVM-C");

    stage_runtime_dll(&dll);
    println!("cargo:rustc-env=ZYL_LLVM_DLL={}", dll.display());
    println!("cargo:rustc-env=ZYL_LLVM_ROOT={}", root.display());
}

fn find_windows_root(pin: &str) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    for key in ["ZYL_LLVM_DIR", &format!("LLVM_SYS_{pin}_PREFIX")] {
        if let Some(value) = env::var_os(key) {
            candidates.push(PathBuf::from(value));
        }
    }
    if let Some(prefix) = llvm_config_prefix(&["llvm-config", &format!("llvm-config-{pin}")]) {
        candidates.push(prefix);
    }
    if let Some(program_files) = env::var_os("ProgramFiles") {
        candidates.push(PathBuf::from(program_files).join("LLVM"));
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        candidates.push(
            PathBuf::from(profile)
                .join("scoop/apps/llvm/current")
                .to_path_buf(),
        );
    }
    candidates.push(PathBuf::from("C:/Program Files/LLVM"));

    candidates
        .into_iter()
        .find(|root| root.join("lib/LLVM-C.lib").is_file() || root.join("LLVM-C.lib").is_file())
}

fn stage_runtime_dll(dll: &Path) {
    let out_dir = env::var("OUT_DIR").expect("cargo sets OUT_DIR");
    // Cargo has used both `<profile>/build/<crate>/out` and
    // `<profile>/build/<crate>/<hash>/out`, so find the `build` directory
    // instead of counting ancestors.
    let profile_dir = Path::new(&out_dir)
        .ancestors()
        .find(|path| path.file_name().is_some_and(|name| name == "build"))
        .and_then(Path::parent)
        .expect("OUT_DIR lives under <target>/<profile>/build")
        .to_path_buf();

    for dir in [profile_dir.clone(), profile_dir.join("deps")] {
        if let Err(error) = std::fs::create_dir_all(&dir) {
            panic!("cannot create {}: {error}", dir.display());
        }
        let dest = dir.join("LLVM-C.dll");
        let needs_copy = match (std::fs::metadata(&dest), std::fs::metadata(dll)) {
            (Ok(to), Ok(from)) => to.len() != from.len(),
            _ => true,
        };
        if needs_copy && let Err(error) = std::fs::copy(dll, &dest) {
            panic!(
                "cannot copy {} to {}: {error}",
                dll.display(),
                dest.display()
            );
        }
    }
}

fn link_unix(pin: &str) {
    let llvm_config = find_llvm_config(pin).unwrap_or_else(|| {
        panic!(
            "LLVM {pin} development files not found.\n\
             Install the LLVM {pin} development package or set `ZYL_LLVM_CONFIG` \
             to the matching `llvm-config`."
        )
    });

    let version = run(&llvm_config, &["--version"]).unwrap_or_default();
    let major = version.split('.').next().unwrap_or("");
    assert!(
        major == pin,
        "`{}` reports LLVM {version}, but LLVM_VERSION pins {pin}",
        llvm_config.display()
    );

    for flag in ["--ldflags", "--libs", "--system-libs"] {
        let output = run(&llvm_config, &[flag]).unwrap_or_default();
        for token in output.split_whitespace() {
            if let Some(path) = token.strip_prefix("-L") {
                println!("cargo:rustc-link-search=native={path}");
            } else if let Some(name) = token.strip_prefix("-l") {
                println!("cargo:rustc-link-lib=dylib={name}");
            }
        }
    }

    println!("cargo:rustc-env=ZYL_LLVM_CONFIG={}", llvm_config.display());
    println!(
        "cargo:rustc-env=ZYL_LLVM_ROOT={}",
        llvm_config
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""))
            .display()
    );
}

fn find_llvm_config(pin: &str) -> Option<PathBuf> {
    if let Some(path) = env::var_os("ZYL_LLVM_CONFIG") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(dir) = env::var_os("ZYL_LLVM_DIR") {
        let path = PathBuf::from(dir).join("bin").join("llvm-config");
        if path.is_file() {
            return Some(path);
        }
    }
    let mut names = vec![format!("llvm-config-{pin}"), "llvm-config".to_string()];
    names.dedup();
    if let Some(path) = names.iter().find_map(|name| which(name)).map(PathBuf::from) {
        return Some(path);
    }
    let path = PathBuf::from(format!("/usr/lib/llvm-{pin}/bin/llvm-config"));
    path.is_file().then_some(path)
}

fn llvm_config_prefix(names: &[&str]) -> Option<PathBuf> {
    names
        .iter()
        .find_map(|name| which(name))
        .and_then(|path| run(Path::new(&path), &["--prefix"]))
        .map(PathBuf::from)
}

fn which(name: &str) -> Option<String> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(&exe))
        .find(|candidate| candidate.is_file())
        .map(|path| path.display().to_string())
}

fn run(program: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}
