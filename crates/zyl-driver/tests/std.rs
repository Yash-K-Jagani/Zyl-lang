use std::path::{Path, PathBuf};
use std::process::Command;

fn std_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/std")
}

fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

/// Stdlib fixtures must agree across engines byte-for-byte.
#[test]
fn std_agrees_across_engines() {
    assert_agrees("vec");
    assert_agrees("map");
    assert_agrees("map_swiss");
    assert_agrees("string");
    assert_agrees("json");
    assert_agrees("determinism");
    assert_agrees("mem");
    assert_agrees("fmt");
    assert_agrees("sort");
    assert_agrees("sort_stability");
    assert_agrees("closures");
    assert_agrees("higher");
    assert_agrees("sync");
    assert_agrees("set");
    assert_agrees("deque");
    assert_agrees("range");
    assert_agrees("arena_vec");
    assert_agrees("vec_drop");
    assert_agrees("consts");
    assert_agrees("pointer");
    assert_agrees("fnptr");
    assert_agrees("wrap");
    assert_agrees("hash");
    assert_agrees("hash_stress");
    assert_agrees("hashset_stress");
    assert_agrees("ref_containers");
    assert_agrees("tuple_drop");
    assert_agrees("enum_drop");
    assert_agrees("enum_named_fields");
    assert_agrees("assign_drop");
    assert_agrees("param_drop");
    assert_agrees("pattern_drop");
    assert_agrees("async");
    assert_agrees("async_nursery");
    assert_agrees("sleep");
    assert_agrees("async_poll");
    assert_agrees("async_many");
    assert_agrees("spawn_env_drop");
    assert_agrees("method_chains");
    assert_agrees("str_return");
}

/// `Nursery::spawn_async` owns the spawn, so its argument must be a
/// direct async call: a plain call or a pre-spawned handle is one
/// E2009 (shape), with no cascading type-mismatch diagnostic. These
/// need a std-loaded check (`check_path`), so they live here rather
/// than in the std-less sema/corpus harnesses.
#[test]
fn spawn_async_requires_a_direct_async_call() {
    use zyl_common::render::render_human;

    let scratch = std::env::temp_dir().join("zyl-spawn-async-shape");
    std::fs::create_dir_all(&scratch).unwrap();
    let check = |name: &str, source: &str| -> String {
        let path = scratch.join(name);
        std::fs::write(&path, source).unwrap();
        let (map, diagnostics) = zyl_driver::check::check_path(&path);
        diagnostics.iter().map(|d| render_human(d, &map)).collect()
    };

    let plain = check(
        "plain.zyl",
        "fn g() -> int { 1 }\n\
         fn main() -> () { let mut n: std::thread::Nursery<int> = std::thread::Nursery::new(); n.spawn_async(g()); print(n.join_all().len()); }\n",
    );
    assert_eq!(
        plain.matches("error[E2009]").count(),
        1,
        "plain call must be exactly one E2009:\n{plain}"
    );
    assert!(
        plain.contains("`spawn_async` expects a direct async call"),
        "{plain}"
    );

    let bound = check(
        "bound.zyl",
        "async fn work(x: int) -> int { x }\n\
         fn main() -> () { let mut n: std::thread::Nursery<int> = std::thread::Nursery::new(); let h = work(1); n.spawn_async(h); print(n.join_all().len()); }\n",
    );
    assert_eq!(
        bound.matches("error[E2009]").count(),
        1,
        "bound handle must be exactly one E2009:\n{bound}"
    );
    assert!(
        bound.contains("`spawn_async` expects a direct async call"),
        "{bound}"
    );

    let direct = check(
        "direct.zyl",
        "async fn work(x: int) -> int { x }\n\
         fn main() -> () { let mut n: std::thread::Nursery<int> = std::thread::Nursery::new(); n.spawn_async(work(1)); print(n.join_all().len()); }\n",
    );
    assert!(
        !direct.contains("error["),
        "direct async call rejected:\n{direct}"
    );
}

/// `std::io` file wrappers are native-only (extern C calls); the
/// interpreter must refuse them with the external-function panic.
#[test]
fn io_native_roundtrip() {
    let program = std_dir().join("io.zyl");
    let expected = b"wrote file body\nline21";
    let scratch = std_dir().join("std_io_roundtrip.txt");
    let _ = std::fs::remove_file(&scratch);
    let _ = std::fs::remove_file(std_dir().join("std_io_missing.txt"));

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("io must check in the interpreter"));
    assert_ne!(
        interp.exit_code, 0,
        "the interpreter must refuse extern calls"
    );
    assert!(
        interp.stderr.contains("external function"),
        "unexpected interpreter stderr: {}",
        interp.stderr
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native io check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native io check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("io-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("io failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("io build: {message}"),
    });
    let output = Command::new(&exe)
        .current_dir(std_dir())
        .output()
        .unwrap_or_else(|error| panic!("run io: {error}"));
    assert_eq!(output.status.code(), Some(0), "io native exit");
    assert_eq!(output.stdout, expected, "io native output");
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_file(&scratch);
}

/// `main -> Result<(), E>` with `E: Error` prints `message()` to
/// stderr and exits 1 on both engines.
#[test]
fn main_error_prints_message() {
    let program = std_dir().join("../errors/main_err.zyl");
    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("main_err failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("main_err: internal: {message}"),
        });
    assert_eq!(interp.exit_code, 1, "main_err interp exit");
    assert_eq!(
        interp.stdout.as_deref().unwrap_or(""),
        "",
        "main_err interp stdout"
    );
    assert_eq!(interp.stderr, "error code 7\n", "main_err interp stderr");

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native main_err check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native main_err check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("main_err-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("main_err failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("main_err build: {message}"),
    });
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run main_err: {error}"));
    assert_eq!(output.status.code(), Some(1), "main_err native exit");
    assert_eq!(
        output.stdout, b"",
        "main_err native stdout: {:?}",
        output.stdout
    );
    assert_eq!(
        output.stderr, b"error code 7\n",
        "main_err native stderr: {:?}",
        output.stderr
    );
    let _ = std::fs::remove_file(&exe);
}

/// `std::fs` + byte I/O are native-only (extern calls); the
/// interpreter must refuse them, native must round-trip.
#[test]
fn fs_native_roundtrip() {
    let program = std_dir().join("fs.zyl");
    let scratch = std_dir().join("std_fs_scratch");
    let _ = std::fs::remove_dir_all(&scratch);

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("fs must check in the interpreter"));
    assert_ne!(
        interp.exit_code, 0,
        "the interpreter must refuse extern calls"
    );
    assert!(
        interp.stderr.contains("external function"),
        "unexpected interpreter stderr: {}",
        interp.stderr
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native fs check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native fs check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("fs-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("fs failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("fs build: {message}"),
    });
    let output = Command::new(&exe)
        .current_dir(std_dir())
        .output()
        .unwrap_or_else(|error| panic!("run fs: {error}"));
    assert_eq!(output.status.code(), Some(0), "fs native exit");
    let expected = "a/b\na/b\nmkdir ok\ntrue\ntrue\nwrite ok\n4\n258\ndata.bin\nrm file ok\nrm sub ok\nrm dir ok\nfalse\n";
    assert_eq!(output.stdout, expected.as_bytes(), "fs native output");
    let _ = std::fs::remove_file(&exe);
    let _ = std::fs::remove_dir_all(&scratch);
}

/// `std::process` + raw `std::mem` allocation are native-only:
/// the interpreter refuses the extern calls; native must spawn
/// itself, observe exit codes, and round-trip memory copies.
#[test]
fn process_native_roundtrip() {
    let program = std_dir().join("process.zyl");

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("process must check in the interpreter"));
    assert_ne!(
        interp.exit_code, 0,
        "the interpreter must refuse extern calls"
    );
    assert!(
        interp.stderr.contains("external function"),
        "unexpected interpreter stderr: {}",
        interp.stderr
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native process check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native process check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("process-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("process failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("process build: {message}"),
    });
    let output = Command::new(&exe)
        .output()
        .unwrap_or_else(|error| panic!("run process: {error}"));
    assert_eq!(output.status.code(), Some(0), "process native exit");
    let expected = "2\n3\n0\nchild code=7\nempty err=-1\ndone\n";
    assert_eq!(output.stdout, expected.as_bytes(), "process native output");
    // Direct exit-code check.
    let exiting = Command::new(&exe)
        .arg("exit3")
        .output()
        .unwrap_or_else(|error| panic!("run process exit3: {error}"));
    assert_eq!(exiting.status.code(), Some(3), "process::exit code");
    assert_eq!(exiting.stdout, b"", "process::exit stdout");
    let _ = std::fs::remove_file(&exe);
}

/// `std::env` is differential with explicit program args + env:
/// argv\[0\] differs per engine presentation, so the fixture only
/// prints its non-emptiness.
#[test]
fn env_agrees_across_engines() {
    // SAFETY: this test owns the variable name; other tests do not read it.
    unsafe { std::env::set_var("ZYL_TEST_ENV", "hello-env") };
    let program = std_dir().join("env.zyl");
    let expected = "argc=3\nalpha,beta\nargv0_nonempty=true\nhello-env\nunset\n";
    let program_args: Vec<String> = vec!["alpha".to_string(), "beta".to_string()];

    let interp = zyl_driver::run::run_path_workers(
        &program,
        zyl_driver::run::Engine::Interp,
        Some(&[]),
        1,
        &program_args,
    )
    .unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("env failed to check: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("env: internal: {message}"),
    });
    assert_eq!(interp.exit_code, 0, "env interp exit: {}", interp.stderr);
    assert_eq!(
        interp.stdout.as_deref().unwrap_or(""),
        expected,
        "env interp output"
    );

    let jit = zyl_driver::run::run_path_workers(
        &program,
        zyl_driver::run::Engine::Jit,
        None,
        1,
        &program_args,
    )
    .unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("env jit failed: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("env jit: internal: {message}"),
    });
    assert_eq!(jit.exit_code, 0, "env jit exit");

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native env check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native env check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("env-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("env failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("env build: {message}"),
    });
    let output = Command::new(&exe)
        .args(["alpha", "beta"])
        .output()
        .unwrap_or_else(|error| panic!("run env: {error}"));
    assert_eq!(output.status.code(), Some(0), "env native exit");
    assert_eq!(output.stdout, expected.as_bytes(), "env native output");
    let _ = std::fs::remove_file(&exe);
}

/// `read_line` is differential: same stdin, same lines, both engines.
#[test]
fn read_line_agrees_across_engines() {
    let program = std_dir().join("read_line.zyl");
    let stdin: &[u8] = b"first\nsecond\r\nthird";
    let expected: &[u8] = b"firstsecondthirdeof";

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(stdin))
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("read_line failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("read_line: internal: {message}"),
        });
    assert_eq!(
        interp.exit_code, 0,
        "read_line interp exit: {}",
        interp.stderr
    );
    assert_eq!(
        interp.stdout.as_deref().unwrap_or("").as_bytes(),
        expected,
        "read_line interp output"
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native read_line check: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native read_line check: runtime archive not built");
        return;
    }
    let exe = std_dir().join("read_line-test.exe");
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
    built.unwrap_or_else(|failure| match failure {
        zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
            panic!("read_line failed to build: {diagnostics:?}")
        }
        zyl_driver::run::Failure::Internal(message) => panic!("read_line build: {message}"),
    });
    let mut child = Command::new(&exe)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("run read_line: {error}"));
    {
        use std::io::Write;
        child
            .stdin
            .as_mut()
            .expect("stdin piped")
            .write_all(stdin)
            .expect("write stdin");
    }
    let output = child.wait_with_output().expect("wait read_line");
    assert_eq!(output.status.code(), Some(0), "read_line native exit");
    assert_eq!(output.stdout, expected, "read_line native output");
    let _ = std::fs::remove_file(&exe);
}

fn assert_agrees(name: &str) {
    let program = std_dir().join(format!("{name}.zyl"));
    let expected = read(&std_dir().join(format!("{name}.out")));

    let interp = zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|failure| match failure {
            zyl_driver::run::Failure::Diagnostics(_, diagnostics) => {
                panic!("{name} failed to check: {diagnostics:?}")
            }
            zyl_driver::run::Failure::Internal(message) => panic!("{name}: internal: {message}"),
        });
    assert_eq!(interp.exit_code, 0, "{name} interp exit: {}", interp.stderr);
    assert_eq!(
        interp.stdout.as_deref().unwrap_or("").as_bytes(),
        expected.as_slice(),
        "{name} interp output"
    );

    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping native check for {name}: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping native check for {name}: runtime archive not built");
        return;
    }
    let exe = std_dir().join(format!("{name}-test.exe"));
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
    assert_eq!(output.status.code(), Some(0), "{name} native exit");
    assert_eq!(output.stdout, expected, "{name} native output");
    let _ = std::fs::remove_file(&exe);
}
