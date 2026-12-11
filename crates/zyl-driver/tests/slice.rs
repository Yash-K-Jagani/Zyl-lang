use std::path::{Path, PathBuf};
use std::process::Command;

fn slice_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/slice")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

#[test]
fn slice_programs_agree_across_engines() {
    for name in ["evaluator", "wc", "tokenizer"] {
        let program = slice_dir().join(format!("{name}.zyl"));
        let input = read(&slice_dir().join(format!("{name}.in")));
        let expected = read(&slice_dir().join(format!("{name}.out")));

        // Interpreter oracle.
        let interp =
            zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&input))
                .unwrap_or_else(|failure| match failure {
                    zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                        panic!("{name} failed to check: {diagnostics:?}")
                    }
                    zyl_driver::run::Failure::Internal(message) => {
                        panic!("{name}: internal: {message}")
                    }
                });
        assert_eq!(interp.exit_code, 0, "{name} interp exit");
        assert_eq!(
            interp.stdout.as_deref().unwrap_or("").as_bytes(),
            expected.as_slice(),
            "{name} interp output"
        );

        // Native binary (where a linker path exists on this host and the
        // runtime archive has been built; the gate builds it first).
        if !zyl_driver::link::native_link_available() {
            eprintln!("skipping native check for {name}: no linker path on this host");
            continue;
        }
        if zyl_driver::link::find_runtime_archive().is_none() {
            eprintln!("skipping native check for {name}: runtime archive not built");
            continue;
        }
        let exe = slice_dir().join(format!("{name}-test.exe"));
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

        let mut child = Command::new(&exe)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("run {name}: {error}"));
        use std::io::Write;
        child.stdin.take().unwrap().write_all(&input).unwrap();
        let output = child.wait_with_output().expect("wait for program");
        assert_eq!(output.status.code(), Some(0), "{name} native exit");
        assert_eq!(output.stdout, expected, "{name} native output");
        let _ = std::fs::remove_file(&exe);
    }
}
