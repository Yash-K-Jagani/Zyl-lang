use std::io::Write;
use std::path::PathBuf;

use zyl_common::{Diagnostic, SourceMap, Span, json::diagnostic_to_json, render::render_human};
use zyl_driver::{check, doctor, exit, format};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(run(&args));
}

fn run(args: &[String]) -> i32 {
    let Some(command) = args.first().map(String::as_str) else {
        print_usage();
        return exit::USAGE;
    };

    match command {
        "-h" | "--help" | "help" => {
            print_usage();
            exit::OK
        }
        "-V" | "--version" => {
            println!("zyl {}", doctor::ZYL_VERSION);
            exit::OK
        }
        "doctor" => cmd_doctor(&args[1..]),
        "check" => cmd_check(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "run" => not_implemented("run", "Phase 4"),
        "build" => not_implemented("build", "Phase 4"),
        other => {
            eprintln!("zyl: unknown command `{other}`");
            eprintln!("run `zyl --help` for usage");
            exit::USAGE
        }
    }
}

fn cmd_doctor(args: &[String]) -> i32 {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other => return usage_error(&format!("`doctor` does not take `{other}`")),
        }
    }

    let report = doctor::report();
    let ok = report.ok();
    if json {
        println!("{}", doctor::render_json(&report));
    } else {
        print!("{}", doctor::render_human(&report));
    }
    if ok { exit::OK } else { exit::INTERNAL }
}

fn cmd_check(args: &[String]) -> i32 {
    let mut json = false;
    let mut paths: Vec<PathBuf> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            other if other.starts_with('-') => {
                return usage_error(&format!("`check` does not take `{other}`"));
            }
            other => paths.push(PathBuf::from(other)),
        }
    }
    if paths.is_empty() {
        return usage_error("`check` takes at least one file");
    }

    let mut errors = 0usize;
    let mut warnings = 0usize;
    for path in &paths {
        let display = path.display().to_string();
        if !path.is_dir()
            && let Err(error) = std::fs::read_to_string(path)
        {
            let mut map = SourceMap::new();
            let file = map.add(display.clone(), "");
            let diagnostic = Diagnostic::error(
                "E0001",
                format!("cannot read file `{display}`: {error}"),
                Span::empty(file, 0),
            );
            emit(&map, &[diagnostic], json);
            errors += 1;
            continue;
        }
        let (map, diagnostics) = check::check_path(path);
        for diagnostic in &diagnostics {
            if diagnostic.is_error() {
                errors += 1;
            } else {
                warnings += 1;
            }
        }
        if !diagnostics.is_empty() {
            emit(&map, &diagnostics, json);
        }
    }

    if errors == 0 && !json {
        let noun = if paths.len() == 1 { "file" } else { "files" };
        println!(
            "checked {} {}, 0 errors, {} warnings",
            paths.len(),
            noun,
            warnings
        );
    }
    if errors > 0 {
        exit::DIAGNOSTICS
    } else {
        exit::OK
    }
}

fn cmd_fmt(args: &[String]) -> i32 {
    let mut check_only = false;
    let mut stdout = false;
    let mut path: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            "--stdout" => stdout = true,
            other if other.starts_with('-') => {
                return usage_error(&format!("`fmt` does not take `{other}`"));
            }
            other => {
                if path.is_some() {
                    return usage_error("`fmt` takes exactly one file");
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        return usage_error("`fmt` takes exactly one file");
    };
    if check_only && stdout {
        return usage_error("`fmt` cannot take both `--check` and `--stdout`");
    }

    let display = path.display().to_string();
    let (map, outcome) = format::fmt_file(&path, check_only);
    match outcome {
        format::Outcome::Failed(diagnostics) => {
            emit(&map, &diagnostics, false);
            exit::DIAGNOSTICS
        }
        format::Outcome::WouldReformat { hunks } => {
            println!("{display}: would reformat ({hunks} hunks)");
            exit::DIAGNOSTICS
        }
        format::Outcome::Formatted(text) => {
            if stdout {
                print!("{text}");
                exit::OK
            } else if check_only {
                exit::OK
            } else {
                match std::fs::write(&path, &text) {
                    Ok(()) => {
                        println!("formatted 1 file");
                        exit::OK
                    }
                    Err(error) => {
                        eprintln!("zyl: cannot write `{display}`: {error}");
                        exit::INTERNAL
                    }
                }
            }
        }
    }
}

fn emit(map: &SourceMap, diagnostics: &[Diagnostic], json: bool) {
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for diagnostic in diagnostics {
        let _ = if json {
            writeln!(out, "{}", diagnostic_to_json(diagnostic, map))
        } else {
            write!(out, "{}", render_human(diagnostic, map))
        };
    }
}

fn not_implemented(command: &str, phase: &str) -> i32 {
    eprintln!("zyl: `{command}` is not implemented in this build (arrives in {phase})");
    exit::INTERNAL
}

fn usage_error(message: &str) -> i32 {
    eprintln!("zyl: {message}");
    eprintln!("run `zyl --help` for usage");
    exit::USAGE
}

fn print_usage() {
    println!(
        "zyl {} — the Zyl compiler

usage:
  zyl doctor [--json]
  zyl check <file>... [--json]
  zyl fmt <file> [--check] [--stdout]
  zyl run <file>
  zyl build <file> [-o <path>]",
        doctor::ZYL_VERSION
    );
}
