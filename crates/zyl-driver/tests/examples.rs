//! End-to-end checks for the programs under `examples/`.
//!
//! Every directory under `examples/compare/` and `examples/zlisp/` is one
//! program implemented in Zyl, Python and Rust. All implementations must
//! produce byte-identical stdout and exit codes for `cases.txt`, and matching
//! error behavior. The test also prints developer-visible comparison metrics
//! (source lines, release build time, artifact size, average run time); set
//! `ZYL_COMPARE_RESULTS` to a path to write them as JSON.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

fn zyl() -> Command {
    Command::new(env!("CARGO_BIN_EXE_zyl"))
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn compare_root() -> PathBuf {
    repo_root().join("examples/compare")
}

struct Runner {
    label: &'static str,
    program: PathBuf,
    prefix: Vec<String>,
}

impl Runner {
    fn new(label: &'static str, program: impl Into<PathBuf>, prefix: Vec<String>) -> Runner {
        Runner {
            label,
            program: program.into(),
            prefix,
        }
    }

    fn command(&self, cwd: &Path, args: &[String]) -> Command {
        let mut command = Command::new(&self.program);
        command.current_dir(cwd);
        command.args(&self.prefix);
        command.args(args);
        command
    }

    fn run(&self, cwd: &Path, args: &[String]) -> Output {
        self.command(cwd, args)
            .output()
            .unwrap_or_else(|error| panic!("run {}: {error}", self.label))
    }

    fn average_ms(&self, cwd: &Path, args: &[String]) -> f64 {
        let warmup = self
            .command(cwd, args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap_or_else(|error| panic!("warm up {}: {error}", self.label));
        assert!(warmup.success(), "{} warm-up failed", self.label);

        const ITERATIONS: u32 = 10;
        let start = Instant::now();
        for _ in 0..ITERATIONS {
            let status = self
                .command(cwd, args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap_or_else(|error| panic!("time {}: {error}", self.label));
            assert!(status.success(), "{} timed run failed", self.label);
        }
        start.elapsed().as_secs_f64() * 1000.0 / f64::from(ITERATIONS)
    }
}

struct Program {
    name: String,
    dir: PathBuf,
    args: Vec<String>,
    expected: String,
}

struct Metrics {
    name: String,
    zyl_lines: usize,
    py_lines: usize,
    rust_lines: usize,
    zyl_build_ms: Option<f64>,
    rust_build_ms: Option<f64>,
    zyl_bytes: Option<u64>,
    rust_bytes: Option<u64>,
    zyl_run_ms: Option<f64>,
    py_run_ms: Option<f64>,
    rust_run_ms: Option<f64>,
}

fn find_python() -> Option<(String, Vec<String>)> {
    // On Windows prefer `python` over the Microsoft Store `python3`
    // app-execution alias, which can launch a different interpreter and
    // adds a few hundred milliseconds of startup overhead.
    let candidates: &[&str] = if cfg!(windows) {
        &["python", "python3", "py"]
    } else {
        &["python3", "python"]
    };
    for candidate in candidates {
        let candidate = *candidate;
        let mut command = Command::new(candidate);
        let prefix = if candidate == "py" {
            command.arg("-3");
            vec!["-3".to_string()]
        } else {
            Vec::new()
        };
        command.arg("--version");
        if let Ok(output) = command.output()
            && output.status.success()
        {
            return Some((candidate.to_string(), prefix));
        }
    }
    None
}

fn source_lines(path: &Path, comment: &str) -> usize {
    fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .lines()
        .filter(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty() && !trimmed.starts_with(comment)
        })
        .count()
}

fn program_dir(name: &str) -> PathBuf {
    let compare = compare_root().join(name);
    if compare.is_dir() {
        return compare;
    }
    repo_root().join("examples").join(name)
}

fn load_program(name: &str) -> Program {
    let dir = program_dir(name);
    let cases = fs::read_to_string(dir.join("cases.txt"))
        .unwrap_or_else(|error| panic!("read {name}/cases.txt: {error}"));
    let args: Vec<String> = cases
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_string)
        .collect();
    assert!(!args.is_empty(), "{name}/cases.txt has no cases");
    let expected = fs::read_to_string(dir.join("expected.txt"))
        .unwrap_or_else(|error| panic!("read {name}/expected.txt: {error}"));
    Program {
        name: name.to_string(),
        dir,
        args,
        expected,
    }
}

fn assert_case(program: &Program, runner: &Runner) {
    let output = runner.run(&program.dir, &program.args);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{} [{}] failed: {stderr}",
        program.name,
        runner.label
    );
    assert_eq!(
        stdout, program.expected,
        "{} [{}] stdout differs",
        program.name, runner.label
    );
}

fn assert_error(
    program: &Program,
    runners: &[Runner],
    args: &[String],
    code: i32,
    stderr: &str,
    context: &str,
) {
    for runner in runners {
        let output = runner.run(&program.dir, args);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let got_stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{} [{}] {context}: stderr={got_stderr:?}",
            program.name,
            runner.label
        );
        assert_eq!(
            got_stderr, stderr,
            "{} [{}] {context}: stderr differs",
            program.name, runner.label
        );
        assert!(
            stdout.is_empty(),
            "{} [{}] {context}: unexpected stdout {stdout:?}",
            program.name,
            runner.label
        );
    }
}

#[test]
fn compare_examples_agree_and_record_metrics() {
    let root = compare_root();
    let mut names: Vec<String> = fs::read_dir(&root)
        .unwrap_or_else(|error| panic!("read {}: {error}", root.display()))
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    let zlisp = repo_root().join("examples/zlisp");
    if zlisp.is_dir() && !names.iter().any(|name| name == "zlisp") {
        names.push("zlisp".to_string());
    }
    names.sort();
    assert!(
        !names.is_empty(),
        "no comparison programs under examples/compare"
    );

    let python = find_python();
    let rustc_ok = Command::new("rustc")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false);
    let can_link = zyl_driver::link::native_link_available()
        && zyl_driver::link::find_runtime_archive().is_some();

    let scratch = tempdir();
    let mut rows = Vec::new();

    for name in &names {
        let program = load_program(name);
        let source = program.dir.join(format!("{name}.zyl"));
        let python_source = program.dir.join(format!("{name}.py"));
        let rust_source = program.dir.join(format!("{name}.rs"));
        for path in [&source, &python_source, &rust_source] {
            assert!(path.is_file(), "missing {}", path.display());
        }

        let mut runners = vec![Runner::new(
            "zyl-run",
            env!("CARGO_BIN_EXE_zyl"),
            vec![
                "run".to_string(),
                "--engine=native".to_string(),
                format!("{name}.zyl"),
                "--".to_string(),
            ],
        )];

        let zyl_exe = scratch.join(format!(
            "{name}-zyl{}",
            if cfg!(windows) { ".exe" } else { "" }
        ));
        let mut zyl_build_ms = None;
        let mut zyl_bytes = None;
        if can_link {
            let start = Instant::now();
            let output = zyl()
                .current_dir(&program.dir)
                .args([
                    "build",
                    "--release",
                    &format!("{name}.zyl"),
                    "-o",
                    zyl_exe.to_string_lossy().as_ref(),
                ])
                .output()
                .expect("build zyl example");
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(0), "build {name}: {stderr}");
            zyl_build_ms = Some(elapsed);
            zyl_bytes = Some(fs::metadata(&zyl_exe).unwrap().len());
            runners.push(Runner::new("zyl-bin", &zyl_exe, Vec::new()));
        }

        if let Some((python_prog, python_prefix)) = &python {
            let mut prefix = python_prefix.clone();
            prefix.push(format!("{name}.py"));
            runners.push(Runner::new("python", python_prog.as_str(), prefix));
        }

        let rust_exe = scratch.join(format!(
            "{name}-rust{}",
            if cfg!(windows) { ".exe" } else { "" }
        ));
        let mut rust_build_ms = None;
        let mut rust_bytes = None;
        if rustc_ok {
            let start = Instant::now();
            let output = Command::new("rustc")
                .args([
                    "--edition=2024",
                    "-C",
                    "opt-level=3",
                    rust_source.to_string_lossy().as_ref(),
                    "-o",
                    rust_exe.to_string_lossy().as_ref(),
                ])
                .output()
                .expect("compile rust counterpart");
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(0), "rustc {name}: {stderr}");
            rust_build_ms = Some(elapsed);
            rust_bytes = Some(fs::metadata(&rust_exe).unwrap().len());
            runners.push(Runner::new("rust", &rust_exe, Vec::new()));
        }

        for runner in &runners {
            assert_case(&program, runner);
        }

        // Matching error behavior is part of the comparison too.
        match name.as_str() {
            "zcalc" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zcalc <expression>...\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["1/0".to_string()],
                    1,
                    "error: division by zero\n",
                    "division by zero",
                );
                assert_error(
                    &program,
                    &runners,
                    &["1+".to_string()],
                    1,
                    "error: invalid expression\n",
                    "invalid expression",
                );
            }
            "zlog" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zlog <logfile>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing.log".to_string()],
                    2,
                    "error: cannot read file\n",
                    "missing file",
                );
            }
            "zcsv" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zcsv <csvfile>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing.csv".to_string()],
                    2,
                    "error: cannot read file\n",
                    "missing file",
                );
                assert_error(
                    &program,
                    &runners,
                    &["bad-header.csv".to_string()],
                    1,
                    "error: invalid header\n",
                    "invalid header",
                );
                assert_error(
                    &program,
                    &runners,
                    &["bad-row.csv".to_string()],
                    1,
                    "error: malformed row 3\n",
                    "malformed row",
                );
            }
            "zword" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zword <textfile>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing.txt".to_string()],
                    2,
                    "error: cannot read file\n",
                    "missing file",
                );
            }
            "ztree" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: ztree <dir>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing-dir".to_string()],
                    2,
                    "error: not a directory\n",
                    "missing directory",
                );
                assert_error(
                    &program,
                    &runners,
                    &["tree/a.txt".to_string()],
                    2,
                    "error: not a directory\n",
                    "file instead of directory",
                );
            }
            "zmandel" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zmandel <width> <height> <max_iter>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["1".to_string(), "2".to_string(), "3".to_string()],
                    2,
                    "usage: zmandel <width> <height> <max_iter>\n",
                    "width too small",
                );
                assert_error(
                    &program,
                    &runners,
                    &["4".to_string(), "4".to_string(), "bad".to_string()],
                    2,
                    "usage: zmandel <width> <height> <max_iter>\n",
                    "non-integer max_iter",
                );
            }
            "zmd" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zmd <file>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing.md".to_string()],
                    2,
                    "error: cannot read file\n",
                    "missing file",
                );
            }
            "zlisp" => {
                assert_error(
                    &program,
                    &runners,
                    &[],
                    2,
                    "usage: zlisp <program>\n",
                    "no arguments",
                );
                assert_error(
                    &program,
                    &runners,
                    &["missing.lisp".to_string()],
                    2,
                    "error: cannot read file\n",
                    "missing file",
                );
                assert_error(
                    &program,
                    &runners,
                    &["parse-error.lisp".to_string()],
                    1,
                    "error: parse error\n",
                    "parse error",
                );
                assert_error(
                    &program,
                    &runners,
                    &["unbound.lisp".to_string()],
                    1,
                    "error: unbound symbol: nope\n",
                    "unbound symbol",
                );
                assert_error(
                    &program,
                    &runners,
                    &["div-zero.lisp".to_string()],
                    1,
                    "error: division by zero\n",
                    "division by zero",
                );
            }
            _ => {}
        }

        let zyl_run = if can_link {
            let runner = runners
                .iter()
                .find(|runner| runner.label == "zyl-bin")
                .unwrap();
            Some(runner.average_ms(&program.dir, &program.args))
        } else {
            None
        };
        let py_run = runners
            .iter()
            .find(|runner| runner.label == "python")
            .map(|runner| runner.average_ms(&program.dir, &program.args));
        let rust_run = runners
            .iter()
            .find(|runner| runner.label == "rust")
            .map(|runner| runner.average_ms(&program.dir, &program.args));

        rows.push(Metrics {
            name: name.clone(),
            zyl_lines: source_lines(&source, "//"),
            py_lines: source_lines(&python_source, "#"),
            rust_lines: source_lines(&rust_source, "//"),
            zyl_build_ms,
            rust_build_ms,
            zyl_bytes,
            rust_bytes,
            zyl_run_ms: zyl_run,
            py_run_ms: py_run,
            rust_run_ms: rust_run,
        });
    }

    println!();
    println!(
        "| Program | Source lines (Zyl/Py/Rust) | Build ms (Zyl/Rust) | Artifact bytes (Zyl/Rust) | Run ms (Zyl/Py/Rust) |"
    );
    println!("|---|---|---|---|---|");
    for row in &rows {
        let build = format!("{}/{}", fmt_ms(row.zyl_build_ms), fmt_ms(row.rust_build_ms));
        let bytes = format!("{}/{}", fmt_bytes(row.zyl_bytes), fmt_bytes(row.rust_bytes));
        let run = format!(
            "{}/{}/{}",
            fmt_ms(row.zyl_run_ms),
            fmt_ms(row.py_run_ms),
            fmt_ms(row.rust_run_ms)
        );
        println!(
            "| `{}` | {}/{}/{} | {build} | {bytes} | {run} |",
            row.name, row.zyl_lines, row.py_lines, row.rust_lines
        );
    }
    if python.is_none() {
        eprintln!("note: no python interpreter found; Python comparison skipped");
    }
    if !rustc_ok {
        eprintln!("note: rustc not found; Rust comparison skipped");
    }
    if !can_link {
        eprintln!("note: native linking unavailable; Zyl release build comparison skipped");
    }

    if let Ok(path) = std::env::var("ZYL_COMPARE_RESULTS") {
        let path = PathBuf::from(&path);
        let path = if path.is_relative() {
            repo_root().join(path)
        } else {
            path
        };
        fs::write(&path, metrics_json(&rows))
            .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
    }
    let _ = fs::remove_dir_all(&scratch);
}

fn fmt_ms(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.1}"),
        None => "n/a".to_string(),
    }
}

fn fmt_bytes(value: Option<u64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "n/a".to_string(),
    }
}

fn json_opt(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.2}"),
        None => "null".to_string(),
    }
}

fn json_bytes(value: Option<u64>) -> String {
    match value {
        Some(value) => value.to_string(),
        None => "null".to_string(),
    }
}

fn metrics_json(rows: &[Metrics]) -> String {
    let mut out = String::new();
    out.push_str("{\n  \"schema\": 1,\n  \"programs\": [\n");
    for (index, row) in rows.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"name\": \"{}\",\n", row.name));
        out.push_str(&format!(
            "      \"source_lines\": {{\"zyl\": {}, \"python\": {}, \"rust\": {}}},\n",
            row.zyl_lines, row.py_lines, row.rust_lines
        ));
        out.push_str(&format!(
            "      \"build_ms\": {{\"zyl\": {}, \"rust\": {}}},\n",
            json_opt(row.zyl_build_ms),
            json_opt(row.rust_build_ms)
        ));
        out.push_str(&format!(
            "      \"artifact_bytes\": {{\"zyl\": {}, \"rust\": {}}},\n",
            json_bytes(row.zyl_bytes),
            json_bytes(row.rust_bytes)
        ));
        out.push_str(&format!(
            "      \"run_ms\": {{\"zyl\": {}, \"python\": {}, \"rust\": {}}}\n",
            json_opt(row.zyl_run_ms),
            json_opt(row.py_run_ms),
            json_opt(row.rust_run_ms)
        ));
        out.push_str(if index + 1 == rows.len() {
            "    }\n"
        } else {
            "    },\n"
        });
    }
    out.push_str("  ]\n}\n");
    out
}

fn tempdir() -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir().join(format!(
        "zyl-examples-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir_all(&base).unwrap();
    base
}
