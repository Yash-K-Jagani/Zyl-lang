//! `zyl-bench`: build the twelve budget programs in Zyl, Rust and C, run
//! each repeatedly, verify identical checksums, and report medians plus
//! geomeans against the runtime budget (≤1.05× Rust, ≤1.15× C).
//!
//! This is a development tool, not part of the compiler: it shells out to
//! the `zyl` binary built next to it, `rustc`, and clang/gcc.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

fn find_on_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&exe))
        .find(|candidate| candidate.is_file())
}

fn zyl_exe() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZYL_BIN") {
        return PathBuf::from(explicit);
    }
    let me = std::env::current_exe().expect("current exe");
    let dir = me.parent().expect("exe dir");
    let candidate = dir.join(if cfg!(windows) { "zyl.exe" } else { "zyl" });
    if candidate.is_file() {
        return candidate;
    }
    // cargo run puts the bench binary in target/<profile>/deps/.
    let deps_candidate = dir
        .parent()
        .map(|p| p.join(if cfg!(windows) { "zyl.exe" } else { "zyl" }));
    deps_candidate.unwrap_or(candidate)
}

fn run_capture(program: &Path, args: &[&str]) -> Result<(String, bool), String> {
    let output = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|error| format!("cannot run `{}`: {error}", program.display()))?;
    // Combined output: build failures report on stderr, and the
    // error messages below must show the real reason.
    Ok((
        format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
        output.status.success(),
    ))
}

struct Row {
    program: String,
    zyl_ms: f64,
    rust_ms: f64,
    c_ms: f64,
    checksum: String,
}

fn median_ms(times: &mut [f64]) -> f64 {
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    times[times.len() / 2]
}

/// Time several executables round-robin: one run of each per round.
/// Timing each binary in a block of consecutive runs lets machine load
/// drift (thermals, background jobs) bias entire programs; interleaving
/// spreads that drift evenly across the compared binaries.
fn time_runs_interleaved(exes: &[&Path], runs: usize) -> Result<Vec<(f64, String)>, String> {
    let mut times: Vec<Vec<f64>> = exes.iter().map(|_| Vec::new()).collect();
    let mut stdout: Vec<String> = exes.iter().map(|_| String::new()).collect();
    for _ in 0..runs {
        for (index, exe) in exes.iter().enumerate() {
            let started = Instant::now();
            let output = Command::new(exe)
                .stdin(Stdio::null())
                .output()
                .map_err(|error| format!("cannot run `{}`: {error}", exe.display()))?;
            times[index].push(started.elapsed().as_secs_f64() * 1000.0);
            if !output.status.success() {
                return Err(format!(
                    "`{}` exited with {:?}: {}",
                    exe.display(),
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr)
                ));
            }
            stdout[index] = String::from_utf8_lossy(&output.stdout).trim().to_string();
        }
    }
    Ok(times
        .iter_mut()
        .zip(stdout)
        .map(|(times, stdout)| (median_ms(times), stdout))
        .collect())
}

fn build_zyl(program: &str, out_dir: &Path, unchecked: bool) -> Result<PathBuf, String> {
    let source = zyl_bench::stub("zyl", program);
    let exe = out_dir.join(format!(
        "{}zyl-{program}{}",
        if unchecked { "unchecked-" } else { "" },
        if cfg!(windows) { ".exe" } else { "" }
    ));
    let zyl = zyl_exe();
    let mut build_args: Vec<String> = vec![
        "build".to_string(),
        "--release".to_string(),
        source.to_string_lossy().into_owned(),
        "-o".to_string(),
        exe.to_string_lossy().into_owned(),
    ];
    if unchecked {
        build_args.push("--unchecked".to_string());
    }
    let arg_refs: Vec<&str> = build_args.iter().map(String::as_str).collect();
    let (stdout, ok) = run_capture(&zyl, &arg_refs)?;
    if !ok {
        return Err(format!("zyl build {program} failed: {stdout}"));
    }
    Ok(exe)
}

fn build_rust(program: &str, out_dir: &Path) -> Result<PathBuf, String> {
    let source = zyl_bench::stub("rust", program);
    let exe = out_dir.join(format!(
        "rust-{program}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ));
    let rustc = find_on_path("rustc").ok_or("rustc not found on PATH")?;
    let (_, ok) = run_capture(
        &rustc,
        &[
            "-O",
            "-o",
            exe.to_string_lossy().as_ref(),
            source.to_string_lossy().as_ref(),
        ],
    )?;
    if !ok {
        return Err(format!("rustc build {program} failed"));
    }
    Ok(exe)
}

fn build_c(program: &str, out_dir: &Path) -> Result<PathBuf, String> {
    let source = zyl_bench::stub("c", program);
    let exe = out_dir.join(format!(
        "c-{program}{}",
        if cfg!(windows) { ".exe" } else { "" }
    ));
    // On Windows, clang drives the MSVC linker (no libm); prefer gcc there.
    let cc = if cfg!(windows) {
        find_on_path("gcc")
            .or_else(|| find_on_path("clang"))
            .or_else(|| find_on_path("cc"))
    } else {
        find_on_path("clang")
            .or_else(|| find_on_path("gcc"))
            .or_else(|| find_on_path("cc"))
    }
    .ok_or("no C compiler (clang/gcc/cc) found on PATH")?;
    let exe_text = exe.to_string_lossy();
    let source_text = source.to_string_lossy();
    let mut c_args: Vec<&str> = vec!["-O3", "-o", exe_text.as_ref(), source_text.as_ref()];
    if !cfg!(windows) {
        c_args.push("-lm");
    }
    let (_, ok) = run_capture(&cc, &c_args)?;
    if !ok {
        return Err(format!("C build {program} failed"));
    }
    Ok(exe)
}

fn geomean(ratios: &[f64]) -> f64 {
    let mean_ln: f64 = ratios.iter().map(|ratio| ratio.ln()).sum::<f64>() / ratios.len() as f64;
    mean_ln.exp()
}

fn feedback_row() -> (f64, f64) {
    // Cold check of a synthetic workspace (~100k lines of small functions).
    let dir = std::env::temp_dir().join(format!("zyl-bench-feedback-{}", std::process::id()));
    let src = dir.join("src");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&src).expect("feedback dirs");
    let mut text = String::with_capacity(4_000_000);
    for i in 0..8000 {
        text.push_str(&format!(
            "fn func{i}(x: int) -> int {{\n    let y = x * 3 + {i};\n    if y > x {{\n        y\n    }} else {{\n        x\n    }}\n}}\n"
        ));
    }
    let main_path = src.join("main.zyl");
    std::fs::write(&main_path, &text).expect("feedback source");
    let zyl = zyl_exe();
    let started = Instant::now();
    let (_, ok) = run_capture(&zyl, &["check", main_path.to_string_lossy().as_ref()])
        .unwrap_or((String::new(), false));
    let cold = started.elapsed().as_secs_f64() * 1000.0;
    // The second check reads the on-disk check cache and skips unchanged
    // bodies; this is the warm path the editor sees after the first save.
    let started = Instant::now();
    let _ = run_capture(&zyl, &["check", main_path.to_string_lossy().as_ref()]);
    let incremental = started.elapsed().as_secs_f64() * 1000.0;
    let _ = std::fs::remove_dir_all(&dir);
    let _ = ok;
    (cold, incremental)
}

fn feedback_only() {
    // Edit->diag latency: apply a one-line edit to a ~56k-line
    // synthetic workspace (8,000 small functions) and re-check. The
    // first check populates the on-disk check cache; later checks skip
    // unchanged function bodies, so this measures the real incremental
    // path rather than a full recheck.
    let dir = std::env::temp_dir().join(format!("zyl-bench-feedback-{}", std::process::id()));
    let src = dir.join("src");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&src).expect("feedback dirs");
    let mut text = String::with_capacity(4_000_000);
    for i in 0..8000 {
        text.push_str(&format!(
            "fn func{i}(x: int) -> int {{\n    let y = x * 3 + {i};\n    if y > x {{\n        y\n    }} else {{\n        x\n    }}\n}}\n"
        ));
    }
    let main_path = src.join("main.zyl");
    std::fs::write(&main_path, &text).expect("feedback source");
    let zyl = zyl_exe();
    let started = Instant::now();
    let (_, ok) = run_capture(&zyl, &["check", main_path.to_string_lossy().as_ref()])
        .unwrap_or((String::new(), false));
    let cold = started.elapsed().as_secs_f64() * 1000.0;
    let _ = ok;
    let mut samples: Vec<f64> = Vec::new();
    for edit in 0..5 {
        let edited = text.replacen(
            &format!("x * 3 + {};", edit),
            &format!("x * 3 + {};", edit + 1),
            1,
        );
        std::fs::write(&main_path, &edited).expect("feedback edit");
        let started = Instant::now();
        let (_, ok) = run_capture(&zyl, &["check", main_path.to_string_lossy().as_ref()])
            .unwrap_or((String::new(), false));
        let _ = ok;
        samples.push(started.elapsed().as_secs_f64() * 1000.0);
        text = edited;
    }
    samples.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = samples[samples.len() / 2];
    let p95 = samples[((samples.len() as f64 * 0.95).ceil() as usize)
        .saturating_sub(1)
        .min(samples.len() - 1)];
    println!(
        "cold {cold:.0}ms  edit->diag p50 {p50:.0}ms  p95 {p95:.0}ms   (56k lines, incremental body recheck)"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let check = args.iter().any(|arg| arg == "--check");
    let write_results = args.iter().any(|arg| arg == "--write-results");
    let unchecked = args.iter().any(|arg| arg == "--unchecked");
    let runs: usize = args
        .iter()
        .position(|arg| arg == "--runs")
        .and_then(|index| args.get(index + 1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(10);

    if args.iter().any(|arg| arg == "--feedback-only") {
        feedback_only();
        return;
    }

    let out_dir = std::env::temp_dir().join(format!("zyl-bench-out-{}", std::process::id()));
    std::fs::create_dir_all(&out_dir).expect("bench out dir");

    let mut rows: Vec<Row> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    for program in zyl_bench::PROGRAMS {
        let program = program.to_string();
        let result = (|| -> Result<Row, String> {
            let zyl_exe = build_zyl(&program, &out_dir, unchecked)?;
            let rust_exe = build_rust(&program, &out_dir)?;
            let c_exe = build_c(&program, &out_dir)?;
            let timed = time_runs_interleaved(
                &[zyl_exe.as_path(), rust_exe.as_path(), c_exe.as_path()],
                runs,
            )?;
            let (zyl_ms, zyl_out) = timed[0].clone();
            let (rust_ms, rust_out) = timed[1].clone();
            let (c_ms, c_out) = timed[2].clone();
            if zyl_out != rust_out || zyl_out != c_out {
                return Err(format!(
                    "checksum mismatch: zyl={zyl_out:?} rust={rust_out:?} c={c_out:?}"
                ));
            }
            Ok(Row {
                program: program.clone(),
                zyl_ms,
                rust_ms,
                c_ms,
                checksum: zyl_out,
            })
        })();
        match result {
            Ok(row) => {
                println!(
                    "{:<16} zyl {:>9.2}ms  rust {:>9.2}ms  c {:>9.2}ms  = {}",
                    row.program, row.zyl_ms, row.rust_ms, row.c_ms, row.checksum
                );
                rows.push(row);
            }
            Err(error) => {
                eprintln!("{program}: {error}");
                failures.push(format!("{program}: {error}"));
            }
        }
    }

    if rows.len() == zyl_bench::PROGRAMS.len() && !rows.is_empty() {
        let vs_rust: Vec<f64> = rows.iter().map(|row| row.zyl_ms / row.rust_ms).collect();
        let vs_c: Vec<f64> = rows.iter().map(|row| row.zyl_ms / row.c_ms).collect();
        let g_rust = geomean(&vs_rust);
        let g_c = geomean(&vs_c);
        let (cold_ms, incr_ms) = feedback_row();
        println!(
            "runtime  geomean {g_rust:.2}x rust  {g_c:.2}x c   ({} programs){}",
            rows.len(),
            if unchecked {
                " [unchecked arithmetic]"
            } else {
                ""
            }
        );
        println!(
            "feed     cold {cold_ms:.0}ms  warm {incr_ms:.0}ms   (synthetic ~56k lines; body-level check cache)"
        );
        if write_results {
            write_results_json(&rows, g_rust, g_c, cold_ms, incr_ms, unchecked);
        }
        if check && (g_rust > 1.05 || g_c > 1.15) {
            eprintln!(
                "bench budget exceeded: geomean {g_rust:.2}x rust (limit 1.05), {g_c:.2}x c (limit 1.15)"
            );
            std::process::exit(1);
        }
    }
    let _ = std::fs::remove_dir_all(&out_dir);
    if !failures.is_empty() {
        eprintln!("{} bench program(s) failed", failures.len());
        std::process::exit(1);
    }
    if rows.is_empty() {
        std::process::exit(1);
    }
}

fn write_results_json(
    rows: &[Row],
    g_rust: f64,
    g_c: f64,
    cold_ms: f64,
    incr_ms: f64,
    unchecked: bool,
) {
    let commit = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let os = std::env::consts::OS;
    let mut json = String::from("{\n");
    json.push_str(&format!(
        "  \"commit\": \"{commit}\",\n  \"os\": \"{os}\",\n"
    ));
    json.push_str(&format!(
        "  \"unchecked\": {},\n  \"geomean_vs_rust\": {g_rust:.4}, \"geomean_vs_c\": {g_c:.4},\n  \"cold_check_ms\": {cold_ms:.1}, \"incremental_check_ms\": {incr_ms:.1},\n  \"programs\": [\n",
        if unchecked { "true" } else { "false" }
    ));
    for (index, row) in rows.iter().enumerate() {
        json.push_str(&format!(
            "    {{\"name\": \"{}\", \"zyl_ms\": {:.3}, \"rust_ms\": {:.3}, \"c_ms\": {:.3}, \"checksum\": \"{}\"}}{}\n",
            row.program,
            row.zyl_ms,
            row.rust_ms,
            row.c_ms,
            row.checksum,
            if index + 1 < rows.len() { "," } else { "" }
        ));
    }
    json.push_str("  ]\n}\n");
    let dir = zyl_bench::bench_root().join("results");
    let _ = std::fs::create_dir_all(&dir);
    let suffix = if unchecked { "-unchecked" } else { "" };
    let path = dir.join(format!("{os}-{commit}{suffix}.json"));
    let _ = std::fs::write(&path, &json);
    println!("wrote {}", path.display());
}
