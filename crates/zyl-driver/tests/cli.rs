use std::path::PathBuf;
use std::process::Command;

fn zyl() -> Command {
    Command::new(env!("CARGO_BIN_EXE_zyl"))
}

#[test]
fn doctor_reports_the_toolchain_and_exits_zero() {
    let output = zyl().arg("doctor").output().expect("run zyl doctor");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "doctor failed: {stdout}");
    assert!(stdout.contains("zyl 0.1.0"));
    assert!(stdout.contains("target  "));
    assert!(stdout.contains("llvm    "));
    assert!(stdout.contains("(linked, in-process)"));
    assert!(stdout.contains("data layout:"));
    assert!(stdout.contains("clang   optional"));
}

#[test]
fn doctor_json_is_one_line() {
    let output = zyl()
        .args(["doctor", "--json"])
        .output()
        .expect("run zyl doctor --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.contains("\"zyl\":\"0.1.0\""));
    assert!(stdout.contains("\"pinned\":\"23\""));
    assert!(stdout.contains("\"linked\":true"));
    assert!(stdout.contains("\"target_machine\":"));
}

#[test]
fn check_empty_file_is_e0001_and_exit_one() {
    let dir = tempdir();
    let file = dir.join("empty.zyl");
    std::fs::write(&file, "").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "empty.zyl"])
        .output()
        .expect("run zyl check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.starts_with("error[E0001]: unexpected end of file"));
    assert!(stdout.contains("--> empty.zyl:1:1"));
}

#[test]
fn check_json_carries_the_code_and_span() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.zyl"), "let x = 1;\n").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "bad.zyl", "--json"])
        .output()
        .expect("run zyl check --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("\"code\":\"E0001\""));
    assert!(stdout.contains("\"file\":\"bad.zyl\""));
    assert!(stdout.contains("\"start\":0"));
}

#[test]
fn invalid_utf8_is_a_diagnostic_not_a_panic() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.zyl"), [0xff, 0xfe, 0x00]).unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "bad.zyl"])
        .output()
        .expect("run zyl check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("error[E0001]: cannot read file"));
    assert!(!stderr.contains("panicked"));
}

#[test]
fn check_json_is_one_object_per_line() {
    let dir = tempdir();
    std::fs::write(dir.join("empty.zyl"), "").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "empty.zyl", "--json"])
        .output()
        .expect("run zyl check --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.starts_with('{') && stdout.trim_end().ends_with('}'));
}

#[test]
fn unknown_command_is_usage() {
    let output = zyl().arg("nope").output().expect("run zyl nope");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn unimplemented_commands_say_so_and_exit_three() {
    let output = zyl().args(["run", "x.zyl"]).output().expect("run zyl run");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(3));
    assert!(stderr.contains("not implemented"));
}

fn tempdir() -> PathBuf {
    let base = std::env::temp_dir().join(format!(
        "zyl-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&base).unwrap();
    base
}
