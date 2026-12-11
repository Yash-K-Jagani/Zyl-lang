use std::path::{Path, PathBuf};
use std::process::Command;

fn contracts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/contracts")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Contract programs must behave identically on both engines, including
/// the violation panic (message, exit code, stdout before the panic).
#[test]
fn contracts_agree_across_engines() {
    assert_agrees("div", 0, None);
    assert_agrees(
        "violate",
        1,
        Some("contract violated: requires b != 0 in `div`"),
    );
    assert_agrees(
        "invariant",
        1,
        Some("contract violated: invariant i < 3 in `main`"),
    );
    assert_agrees(
        "strict",
        1,
        Some("contract violated: requires b != 0 in `div`"),
    );
    assert_agrees("refine", 0, None);
    assert_agrees(
        "refine_runtime",
        1,
        Some("refinement violated: value outside `0..=100` in `Percent`"),
    );
}

/// The gate fixture: an out-of-range literal is `E6003` at check time.
#[test]
fn refine_literal_out_of_range_is_e6003() {
    let program = contracts_dir().join("refine_bad.zyl");
    let output = Command::new(env!("CARGO_BIN_EXE_zyl"))
        .arg("check")
        .arg(&program)
        .output()
        .expect("run zyl check refine_bad");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("error[E6003]"), "{stdout}");
    assert!(
        stdout.contains("101 is outside the refinement `0..=100`"),
        "{stdout}"
    );
}

/// `zyl check --level=prove` discharges what it can and rejects the
/// rest with `E6004` naming the obligation.
#[test]
fn prove_level_cli() {
    let div = contracts_dir().join("div.zyl");
    let output = Command::new(env!("CARGO_BIN_EXE_zyl"))
        .args(["check", "--level=prove"])
        .arg(&div)
        .output()
        .expect("run zyl check --level=prove");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");

    let violate = contracts_dir().join("violate.zyl");
    let output = Command::new(env!("CARGO_BIN_EXE_zyl"))
        .args(["check", "--level=prove"])
        .arg(&violate)
        .output()
        .expect("run zyl check --level=prove violate");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("error[E6004]"), "{stdout}");
    assert!(
        stdout.contains("cannot discharge `requires b != 0` of `div`"),
        "{stdout}"
    );
}

fn assert_agrees(name: &str, exit_code: i32, panic_text: Option<&str>) {
    let program = contracts_dir().join(format!("{name}.zyl"));
    let expected = read(&contracts_dir().join(format!("{name}.out")));

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("{name} failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("{name}: internal: {message}"),
        });
    assert_eq!(interp.exit_code, exit_code, "{name} interp exit");
    assert_eq!(
        interp.stdout.as_deref().unwrap_or("").as_bytes(),
        expected.as_slice(),
        "{name} interp output"
    );
    if let Some(text) = panic_text {
        assert!(
            interp.stderr.contains(text),
            "{name} interp stderr: {}",
            interp.stderr
        );
    }

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native check for {name}: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native check for {name}: runtime archive not built");
        return;
    }
    let exe = contracts_dir().join(format!("{name}-test.exe"));
    let built = zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    );
    let built = built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("{name} failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("{name} build: {message}"),
    });
    assert_eq!(built.exit_code, 0, "{name} build exit: {}", built.stderr);

    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run {name}: {error}"));
    assert_eq!(output.status.code(), Some(exit_code), "{name} native exit");
    assert_eq!(output.stdout, expected, "{name} native output");
    if let Some(text) = panic_text {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(text), "{name} native stderr: {stderr}");
    }
    let _ = std::fs::remove_file(&exe);
}
