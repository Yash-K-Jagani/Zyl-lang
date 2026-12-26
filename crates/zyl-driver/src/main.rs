use std::io::Write;
use std::path::{Path, PathBuf};

use zyl_common::{
    Diagnostic, SourceMap, Span, json::diagnostic_to_json, json::quote, render::render_human,
};
use zyl_driver::{
    check, complete, doc, doctor, exit, explain, fix, format, link, project, query, run,
};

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
        "bindgen" => cmd_bindgen(&args[1..]),
        "fmt" => cmd_fmt(&args[1..]),
        "run" => cmd_run(&args[1..]),
        "test" => cmd_test(&args[1..]),
        "doc" => cmd_doc(&args[1..]),
        "fix" => cmd_fix(&args[1..]),
        "explain" => cmd_explain(&args[1..]),
        "query" => cmd_query(&args[1..]),
        "completions" => cmd_completions(&args[1..]),
        "man" => cmd_man(&args[1..]),
        "grammar" => cmd_grammar(&args[1..]),
        "lsp" => cmd_lsp(&args[1..]),
        "new" => cmd_new(&args[1..]),
        "lock" => cmd_lock(&args[1..]),
        "add" => cmd_add(&args[1..]),
        "remove" => cmd_remove(&args[1..]),
        "tree" => cmd_tree(&args[1..]),
        "why" => cmd_why(&args[1..]),
        "outdated" => cmd_outdated(&args[1..]),
        "vendor" => cmd_vendor(&args[1..]),
        "audit" => cmd_audit(&args[1..]),
        "cache" => cmd_cache(&args[1..]),
        "release" => cmd_release(&args[1..]),
        "registry" => cmd_registry(&args[1..]),
        "build" => cmd_build(&args[1..]),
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
    let mut level: Option<u8> = None;
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--level=") {
            level = Some(match parse_level(value) {
                Some(level) => level,
                None => {
                    return usage_error("`--level` takes `check`, `strict`, or `prove`");
                }
            });
        } else if arg == "--level" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--level` needs a value");
            };
            level = Some(match parse_level(value) {
                Some(level) => level,
                None => {
                    return usage_error("`--level` takes `check`, `strict`, or `prove`");
                }
            });
        } else if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            return usage_error(&format!("`check` does not take `{arg}`"));
        } else {
            paths.push(PathBuf::from(arg));
        }
        index += 1;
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
        let (map, diagnostics) = check::check_path_level(path, level);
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

fn parse_level(word: &str) -> Option<u8> {
    match word {
        "check" => Some(0),
        "strict" => Some(1),
        "prove" => Some(2),
        _ => None,
    }
}

fn cmd_bindgen(args: &[String]) -> i32 {
    let mut path: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            other if other.starts_with('-') => {
                return usage_error(&format!("`bindgen` does not take `{other}`"));
            }
            other => {
                if path.is_some() {
                    return usage_error("`bindgen` takes exactly one header");
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let Some(path) = path else {
        return usage_error("`bindgen` takes exactly one header");
    };
    let display = path.display().to_string();
    let source = match std::fs::read_to_string(&path) {
        Ok(source) => source,
        Err(error) => {
            let mut map = SourceMap::new();
            let file = map.add(display.clone(), String::new());
            let diagnostic = Diagnostic::error(
                "E0001",
                format!("cannot read file `{display}`: {error}"),
                Span::empty(file, 0),
            );
            emit(&map, &[diagnostic], false);
            return exit::DIAGNOSTICS;
        }
    };
    let source_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(display.as_str());
    match zyl_bindgen::bindgen(source_name, &source) {
        Ok(text) => {
            print!("{text}");
            exit::OK
        }
        Err(error) => {
            let mut map = SourceMap::new();
            let file = map.add(display.clone(), source.clone());
            let at = offset_of(&source, error.line, error.column);
            let diagnostic = Diagnostic::error("E5011", error.message, Span::empty(file, at))
                .with_primary_label("bindgen cannot represent this declaration")
                .with_help("resolve it before bindgen, or write the declaration by hand");
            emit(&map, &[diagnostic], false);
            exit::DIAGNOSTICS
        }
    }
}

/// Byte offset of a 1-based line and column, for diagnostics in a C header.
fn offset_of(source: &str, line: usize, column: usize) -> u32 {
    let mut offset = 0usize;
    for (index, text) in source.split('\n').enumerate() {
        if index + 1 == line {
            let line_len = text.strip_suffix('\r').map_or(text.len(), str::len);
            let column = column.saturating_sub(1).min(line_len);
            return (offset + column) as u32;
        }
        offset += text.len() + 1;
    }
    source.len() as u32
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
    if path.is_dir() {
        if stdout {
            return usage_error("`fmt --stdout` takes a single file, not a directory");
        }
        return fmt_directory(&path, check_only);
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

/// `fmt <dir>`: format every `.zyl` file under a directory
/// (recursively), mirroring how `check`/`test` accept directories.
fn fmt_directory(dir: &Path, check_only: bool) -> i32 {
    fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "zyl") {
                out.push(path);
            }
        }
    }
    let mut files = Vec::new();
    collect(dir, &mut files);
    files.sort();
    if files.is_empty() {
        eprintln!("zyl: no .zyl files in `{}`", dir.display());
        return exit::DIAGNOSTICS;
    }
    let mut worst = exit::OK;
    let mut formatted = 0;
    for file in &files {
        let display = file.display().to_string();
        let (map, outcome) = format::fmt_file(file, check_only);
        match outcome {
            format::Outcome::Failed(diagnostics) => {
                emit(&map, &diagnostics, false);
                worst = exit::DIAGNOSTICS;
            }
            format::Outcome::WouldReformat { hunks } => {
                println!("{display}: would reformat ({hunks} hunks)");
                worst = exit::DIAGNOSTICS;
            }
            format::Outcome::Formatted(text) => {
                if !check_only {
                    match std::fs::write(file, &text) {
                        Ok(()) => formatted += 1,
                        Err(error) => {
                            eprintln!("zyl: cannot write `{display}`: {error}");
                            worst = exit::INTERNAL;
                        }
                    }
                }
            }
        }
    }
    if !check_only && worst == exit::OK {
        println!(
            "formatted {formatted} file{}",
            if formatted == 1 { "" } else { "s" }
        );
    }
    worst
}

/// JSON surface for `run`: program output passes through as-is, then
/// one schema-1 envelope line reports the exit code and stderr.
fn finish_outcome_json(result: Result<run::Outcome, run::Failure>) -> i32 {
    match result {
        Ok(outcome) => {
            if let Some(stdout) = &outcome.stdout {
                write_stdout(stdout);
            }
            eprint!("{}", outcome.stderr);
            println!(
                "{{\"schema\":1,\"exit_code\":{},\"stderr\":{}}}",
                outcome.exit_code,
                quote(&outcome.stderr)
            );
            outcome.exit_code
        }
        Err(run::Failure::Diagnostics(map, diagnostics)) => {
            emit(&map, &diagnostics, true);
            exit::DIAGNOSTICS
        }
        Err(run::Failure::Internal(message)) => {
            eprintln!("{{\"schema\":1,\"error\":{}}}", quote(&message));
            exit::INTERNAL
        }
    }
}

fn finish_outcome(result: Result<run::Outcome, run::Failure>) -> i32 {
    match result {
        Ok(outcome) => {
            if let Some(stdout) = &outcome.stdout {
                write_stdout(stdout);
            }
            eprint!("{}", outcome.stderr);
            outcome.exit_code
        }
        Err(run::Failure::Diagnostics(map, diagnostics)) => {
            emit(&map, &diagnostics, false);
            exit::DIAGNOSTICS
        }
        Err(run::Failure::Internal(message)) => {
            eprintln!("zyl: {message}");
            exit::INTERNAL
        }
    }
}

/// Write program output without panicking when the reader goes away
/// early (e.g. `--emit=mir … | Select-Object -First 60` closes the
/// pipe): `print!` would panic on the broken pipe and report a
/// spurious failure for a successful build.
fn write_stdout(text: &str) {
    use std::io::Write;
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

/// `--workers` value: a positive logical worker bound (interp only).
fn parse_workers(text: &str) -> Option<usize> {
    match text.parse::<usize>() {
        Ok(n) if (1..=1024).contains(&n) => Some(n),
        _ => None,
    }
}

/// Fold `--link-lib` paths into `ZYL_LINK_LIBS` so every link flavor in
/// `link.rs` picks them up (project archives/shared objects linked
/// after the runtime archive).
fn apply_link_libs(libs: &[PathBuf]) {
    if libs.is_empty() {
        return;
    }
    let mut all: Vec<PathBuf> = std::env::var_os("ZYL_LINK_LIBS")
        .map(|value| std::env::split_paths(&value).collect())
        .unwrap_or_default();
    all.extend(libs.iter().cloned());
    if let Ok(joined) = std::env::join_paths(&all) {
        // SAFETY: CLI startup, before any worker threads spawn.
        unsafe { std::env::set_var("ZYL_LINK_LIBS", joined) };
    }
}

fn cmd_run(args: &[String]) -> i32 {
    let mut engine = run::Engine::Native;
    let mut engine_seen = false;
    let mut workers: Option<usize> = None;
    let mut json = false;
    let mut link_libs: Vec<PathBuf> = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut program_args: Vec<String> = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if arg == "--" {
            program_args.extend(args[index + 1..].iter().cloned());
            break;
        } else if let Some(value) = arg.strip_prefix("--engine=") {
            engine = run::Engine::parse(value).unwrap_or_else(|| {
                eprintln!("zyl: `--engine` takes `native`, `jit`, or `interp`");
                std::process::exit(exit::USAGE);
            });
            engine_seen = true;
        } else if arg == "--engine" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--engine` needs a value");
            };
            engine = match run::Engine::parse(value) {
                Some(engine) => engine,
                None => return usage_error("`--engine` takes `native`, `jit`, or `interp`"),
            };
            engine_seen = true;
        } else if let Some(value) = arg.strip_prefix("--workers=") {
            match parse_workers(value) {
                Some(n) => workers = Some(n),
                None => return usage_error("`--workers` takes a positive integer"),
            }
        } else if arg == "--workers" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--workers` needs a value");
            };
            match parse_workers(value) {
                Some(n) => workers = Some(n),
                None => return usage_error("`--workers` takes a positive integer"),
            }
        } else if arg == "--json" {
            json = true;
        } else if let Some(value) = arg.strip_prefix("--link-lib=") {
            link_libs.push(PathBuf::from(value));
        } else if arg == "--link-lib" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--link-lib` needs a path");
            };
            link_libs.push(PathBuf::from(value));
        } else if arg.starts_with('-') {
            return usage_error(&format!("`run` does not take `{arg}`"));
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            return usage_error("`run` takes exactly one file");
        }
        index += 1;
    }
    let _ = engine_seen;
    if workers.is_some() && engine != run::Engine::Interp {
        return usage_error("`--workers` is a deterministic-scheduler flag for `--engine=interp`");
    }
    let Some(path) = path.or_else(default_project_entry) else {
        return usage_error("`run` takes exactly one file");
    };
    apply_link_libs(&link_libs);
    let result = run::run_path_workers(&path, engine, None, workers.unwrap_or(1), &program_args);
    if json {
        finish_outcome_json(result)
    } else {
        finish_outcome(result)
    }
}

fn cmd_test(args: &[String]) -> i32 {
    let mut engine = run::Engine::Native;
    let mut workers: Option<usize> = None;
    let mut json = false;
    let mut link_libs: Vec<PathBuf> = Vec::new();
    let mut path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--engine=") {
            engine = match run::Engine::parse(value) {
                Some(engine) => engine,
                None => return usage_error("`--engine` takes `native`, `jit`, or `interp`"),
            };
        } else if arg == "--engine" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--engine` needs a value");
            };
            engine = match run::Engine::parse(value) {
                Some(engine) => engine,
                None => return usage_error("`--engine` takes `native`, `jit`, or `interp`"),
            };
        } else if let Some(value) = arg.strip_prefix("--workers=") {
            match parse_workers(value) {
                Some(n) => workers = Some(n),
                None => return usage_error("`--workers` takes a positive integer"),
            }
        } else if arg == "--workers" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--workers` needs a value");
            };
            match parse_workers(value) {
                Some(n) => workers = Some(n),
                None => return usage_error("`--workers` takes a positive integer"),
            }
        } else if arg == "--json" {
            json = true;
        } else if let Some(value) = arg.strip_prefix("--link-lib=") {
            link_libs.push(PathBuf::from(value));
        } else if arg == "--link-lib" {
            index += 1;
            let Some(value) = args.get(index) else {
                return usage_error("`--link-lib` needs a path");
            };
            link_libs.push(PathBuf::from(value));
        } else if arg.starts_with('-') {
            return usage_error(&format!("`test` does not take `{arg}`"));
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            return usage_error("`test` takes exactly one directory or file");
        }
        index += 1;
    }
    if workers.is_some() && engine != run::Engine::Interp {
        return usage_error("`--workers` is a deterministic-scheduler flag for `--engine=interp`");
    }
    let Some(path) = path else {
        return usage_error("`test` takes exactly one directory or file");
    };
    let mut files: Vec<PathBuf> = Vec::new();
    if path.is_file() {
        files.push(path.clone());
    } else if path.is_dir() {
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) => {
                eprintln!("zyl: cannot read directory `{}`: {error}", path.display());
                return exit::INTERNAL;
            }
        };
        for entry in entries.flatten() {
            let candidate = entry.path();
            if candidate.extension().is_some_and(|ext| ext == "zyl") {
                files.push(candidate);
            }
        }
        files.sort();
    } else {
        return usage_error(&format!("`{}` is not a file or directory", path.display()));
    }
    if files.is_empty() {
        eprintln!("zyl: no .zyl files in `{}`", path.display());
        return exit::USAGE;
    }
    apply_link_libs(&link_libs);
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut entries: Vec<String> = Vec::new();
    for file in &files {
        let display = file.display().to_string();
        match run::run_path_workers(file, engine, Some(&[]), workers.unwrap_or(1), &[]) {
            Ok(outcome) if outcome.exit_code == 0 => {
                passed += 1;
                if json {
                    entries.push(format!(
                        "{{\"file\":{},\"pass\":true,\"exit_code\":0,\"schema\":1}}",
                        quote(&display)
                    ));
                } else {
                    println!("pass {display}");
                }
            }
            Ok(outcome) => {
                failed += 1;
                if json {
                    entries.push(format!(
                        "{{\"file\":{},\"pass\":false,\"exit_code\":{},\"stderr\":{},\"schema\":1}}",
                        quote(&display),
                        outcome.exit_code,
                        quote(&outcome.stderr)
                    ));
                } else {
                    println!("FAIL {display} (exit {})", outcome.exit_code);
                    eprint!("{}", outcome.stderr);
                }
            }
            Err(run::Failure::Diagnostics(map, diagnostics)) => {
                failed += 1;
                if json {
                    let objects: Vec<String> = diagnostics
                        .iter()
                        .map(|diagnostic| diagnostic_to_json(diagnostic, &map))
                        .collect();
                    entries.push(format!(
                        "{{\"file\":{},\"pass\":false,\"diagnostics\":[{}],\"schema\":1}}",
                        quote(&display),
                        objects.join(",")
                    ));
                } else {
                    println!("FAIL {display}");
                    emit(&map, &diagnostics, false);
                }
            }
            Err(run::Failure::Internal(message)) => {
                failed += 1;
                if json {
                    entries.push(format!(
                        "{{\"file\":{},\"pass\":false,\"error\":{},\"schema\":1}}",
                        quote(&display),
                        quote(&message)
                    ));
                } else {
                    println!("FAIL {display}");
                    eprintln!("zyl: {message}");
                }
            }
        }
    }
    if json {
        println!("[{}]", entries.join(","));
    } else {
        println!("{passed} passed, {failed} failed");
    }
    if failed > 0 {
        exit::DIAGNOSTICS
    } else {
        exit::OK
    }
}

fn cmd_doc(args: &[String]) -> i32 {
    let mut check_only = false;
    let mut path: Option<PathBuf> = None;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            other if other.starts_with('-') => {
                return usage_error(&format!("`doc` does not take `{other}`"));
            }
            other => {
                if path.is_some() {
                    return usage_error("`doc` takes exactly one directory");
                }
                path = Some(PathBuf::from(other));
            }
        }
    }
    let dir = match path {
        Some(path) => path,
        None => {
            // Default: the stdlib sources when run from the repo root.
            let candidate = PathBuf::from("crates/zyl-stdlib/src");
            if candidate.is_dir() {
                candidate
            } else {
                return usage_error("`doc` needs a directory (or run from the repo root)");
            }
        }
    };
    match doc::collect(&dir) {
        Ok(items) => {
            let missing = doc::undocumented(&items);
            if check_only {
                if missing.is_empty() {
                    println!("doc: {} documented items, 0 undocumented", items.len());
                    exit::OK
                } else {
                    for line in &missing {
                        eprintln!("undocumented: {line}");
                    }
                    eprintln!("doc: {} undocumented item(s)", missing.len());
                    exit::DIAGNOSTICS
                }
            } else {
                print!("{}", doc::render(&items));
                if missing.is_empty() {
                    exit::OK
                } else {
                    exit::DIAGNOSTICS
                }
            }
        }
        Err(message) => {
            eprintln!("zyl: {message}");
            exit::INTERNAL
        }
    }
}

fn cmd_build(args: &[String]) -> i32 {
    let mut out: Option<PathBuf> = None;
    let mut json = false;
    let mut locked = false;
    let mut offline = false;
    let mut mode = run::EmitMode::Binary;
    let mut release = false;
    let mut debug_info = false;
    let mut unchecked = false;
    let mut link_libs: Vec<PathBuf> = Vec::new();
    let mut pgo_generate: Option<String> = None;
    let mut pgo_profile: Option<String> = None;
    let mut sanitize: Option<String> = None;
    let mut path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "-o" | "--output" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return usage_error("`-o` needs a path");
                };
                out = Some(PathBuf::from(value));
            }
            "--release" => release = true,
            "--debug-info" => debug_info = true,
            "--unchecked" => unchecked = true,
            _ if arg.starts_with("--link-lib=") => {
                link_libs.push(PathBuf::from(&arg["--link-lib=".len()..]));
            }
            "--link-lib" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return usage_error("`--link-lib` needs a path");
                };
                link_libs.push(PathBuf::from(value));
            }
            "--pgo-generate" => pgo_generate = Some("default.profdata".to_string()),
            _ if arg.starts_with("--pgo-generate=") => {
                pgo_generate = Some(arg["--pgo-generate=".len()..].to_string());
            }
            _ if arg.starts_with("--pgo=") => {
                pgo_profile = Some(arg["--pgo=".len()..].to_string());
            }
            "--pgo" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return usage_error("`--pgo` needs a profile path");
                };
                pgo_profile = Some(value.clone());
            }
            "--json" => json = true,
            "--locked" => locked = true,
            "--offline" => offline = true,
            _ if arg.starts_with("--emit=") => {
                mode = match &arg["--emit=".len()..] {
                    "obj" => run::EmitMode::Object,
                    "llvm-ir" => run::EmitMode::LlvmIr,
                    "mir" => run::EmitMode::Mir,
                    "bin" => run::EmitMode::Binary,
                    other => return usage_error(&format!("unknown `--emit={other}`")),
                };
            }
            _ if arg.starts_with("--sanitize=") => {
                sanitize = Some(arg["--sanitize=".len()..].to_string());
            }
            "--sanitize" => {
                index += 1;
                let Some(value) = args.get(index) else {
                    return usage_error("`--sanitize` needs a value");
                };
                sanitize = Some(value.clone());
            }
            other if other.starts_with('-') => {
                return usage_error(&format!("`build` does not take `{other}`"));
            }
            other => {
                if path.is_some() {
                    return usage_error("`build` takes exactly one file");
                }
                path = Some(PathBuf::from(other));
            }
        }
        index += 1;
    }
    let Some(path) = path.or_else(default_project_entry) else {
        return usage_error("`build` takes exactly one file");
    };
    let _ = link::find_runtime_archive;
    // Project preconditions: --locked verifies zyl.lock against the
    // manifest; --offline refuses registry deps that are not vendored.
    let project = project::load_manifest(&project_dir()).ok().or_else(|| {
        path.parent()
            .and_then(|parent| project::load_manifest(parent).ok())
    });
    if let Some((dir, manifest)) = &project {
        if locked && let Err(message) = project::lock_check(dir, manifest) {
            eprintln!("zyl build: --locked refused: {message}");
            return exit::DIAGNOSTICS;
        }
        if offline {
            for (name, dependency) in &manifest.dependencies {
                if let zyl_manifest::Dependency::Registry(_) = dependency
                    && !dir.join("vendor").join(name).is_dir()
                {
                    eprintln!(
                        "zyl build: --offline cannot fetch `{name}` (run `zyl vendor` first)"
                    );
                    return exit::DIAGNOSTICS;
                }
            }
        }
    } else if locked || offline {
        eprintln!("zyl build: --locked/--offline need a zyl.toml project");
        return exit::USAGE;
    }
    if unchecked {
        // Measurement mode: lower every body as if wrapped in
        // `unchecked {}` (see `zyl-bench --unchecked`).
        // SAFETY: single-threaded CLI startup; no other thread reads the
        // environment concurrently at this point.
        unsafe { std::env::set_var("ZYL_UNCHECKED", "1") };
    }
    apply_link_libs(&link_libs);
    let result = run::build_path(
        &path,
        mode,
        out,
        release,
        debug_info,
        pgo_generate,
        pgo_profile,
        sanitize,
    );
    // SBOM per build (best-effort alongside a project).
    if result.is_ok()
        && let Some((dir, manifest)) = &project
    {
        let _ = project::write_sbom(dir, manifest);
    }
    if json {
        match result {
            Ok(outcome) => {
                let output = outcome
                    .stdout
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                println!(
                    "{{\"schema\":1,\"output\":{},\"exit_code\":{}}}",
                    quote(&output),
                    outcome.exit_code
                );
                outcome.exit_code
            }
            Err(run::Failure::Diagnostics(map, diagnostics)) => {
                emit(&map, &diagnostics, true);
                exit::DIAGNOSTICS
            }
            Err(run::Failure::Internal(message)) => {
                eprintln!("{{\"schema\":1,\"error\":{}}}", quote(&message));
                exit::INTERNAL
            }
        }
    } else {
        finish_outcome(result)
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

fn usage_error(message: &str) -> i32 {
    eprintln!("zyl: {message}");
    eprintln!("run `zyl --help` for usage");
    exit::USAGE
}

fn cmd_completions(args: &[String]) -> i32 {
    let [shell] = args else {
        return usage_error("`completions` takes exactly one shell (bash, zsh, fish, powershell)");
    };
    match complete::completions(shell) {
        Some(script) => {
            print!("{script}");
            exit::OK
        }
        None => usage_error(&format!(
            "unknown shell `{shell}` (bash, zsh, fish, powershell)"
        )),
    }
}

fn cmd_man(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`man` does not take `{arg}`"));
    }
    print!("{}", complete::man_page(doctor::ZYL_VERSION));
    exit::OK
}

fn cmd_grammar(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`grammar` does not take `{arg}`"));
    }
    print!("{}", complete::textmate_grammar());
    exit::OK
}

fn cmd_lsp(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`lsp` does not take `{arg}`"));
    }
    use std::io::BufReader;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    zyl_lsp::serve(BufReader::new(stdin.lock()), stdout.lock())
}

fn cmd_new(args: &[String]) -> i32 {
    let [name] = args else {
        return usage_error("`new` takes exactly one project name");
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        return usage_error(&format!("invalid project name `{name}`"));
    }
    let dir = PathBuf::from(name);
    if dir.exists() {
        eprintln!("zyl new: `{name}` already exists");
        return exit::DIAGNOSTICS;
    }
    let src = dir.join("src");
    if let Err(error) = std::fs::create_dir_all(&src) {
        eprintln!("zyl new: cannot create `{name}`: {error}");
        return exit::INTERNAL;
    }
    let manifest = zyl_manifest::Manifest {
        name: name.clone(),
        version: "0.1.0".to_string(),
        edition: "2027".to_string(),
        capabilities: Vec::new(),
        dependencies: std::collections::BTreeMap::new(),
    };
    let _ = std::fs::write(dir.join("zyl.toml"), manifest.render());
    let _ = std::fs::write(
        src.join("main.zyl"),
        "fn main() -> () {\n    print(\"hello, zyl\");\n}\n",
    );
    println!("created {name}");
    exit::OK
}

fn project_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// Default entry for a `zyl new` project: `src/main.zyl` in the current
/// project directory. Explicit file arguments still win.
fn default_project_entry() -> Option<PathBuf> {
    let dir = project_dir();
    let entry = dir.join("src").join("main.zyl");
    (dir.join("zyl.toml").is_file() && entry.is_file()).then_some(entry)
}

fn load_project() -> Result<(PathBuf, zyl_manifest::Manifest), i32> {
    project::load_manifest(&project_dir()).map_err(|message| {
        eprintln!("zyl: {message}");
        exit::DIAGNOSTICS
    })
}

fn cmd_lock(args: &[String]) -> i32 {
    let check_only = args.iter().any(|arg| arg == "--check");
    if let Some(other) = args
        .iter()
        .find(|arg| *arg != "--check" && *arg != "--write")
    {
        return usage_error(&format!("`lock` does not take `{other}`"));
    }
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    if check_only {
        return match project::lock_check(&dir, &manifest) {
            Ok(()) => {
                println!("lock: clean");
                exit::OK
            }
            Err(message) => {
                eprintln!("zyl lock: {message}");
                exit::DIAGNOSTICS
            }
        };
    }
    match project::generate_lock(&dir, &manifest, false) {
        Ok(packages) => {
            let text = project::render_lock(&packages);
            match std::fs::write(dir.join("zyl.lock"), text) {
                Ok(()) => {
                    println!("lock: {} package(s) pinned", packages.len());
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl lock: cannot write zyl.lock: {error}");
                    exit::INTERNAL
                }
            }
        }
        Err(message) => {
            eprintln!("zyl lock: {message}");
            exit::DIAGNOSTICS
        }
    }
}

fn save_manifest(dir: &Path, manifest: &zyl_manifest::Manifest) -> i32 {
    match std::fs::write(dir.join("zyl.toml"), manifest.render()) {
        Ok(()) => exit::OK,
        Err(error) => {
            eprintln!("zyl: cannot write zyl.toml: {error}");
            exit::INTERNAL
        }
    }
}

fn cmd_add(args: &[String]) -> i32 {
    let [spec] = args else {
        return usage_error("`add` takes one dependency, e.g. `text@1.2` or `local@../local`");
    };
    let Some((name, target)) = spec.split_once('@') else {
        return usage_error("`add` takes `name@version` or `name@path`");
    };
    let (dir, mut manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    let is_path = target.contains('/') || target.contains('\\') || target.starts_with('.');
    let dependency = if is_path {
        zyl_manifest::Dependency::Path(PathBuf::from(target))
    } else {
        zyl_manifest::Dependency::Registry(target.to_string())
    };
    // A hosted registry can supply a version the project has not seen
    // yet. Fetch and verify before the manifest changes.
    if let zyl_manifest::Dependency::Registry(version) = &dependency
        && project::registry_source(&dir, name, version).is_none()
        && let Ok(base) = std::env::var("ZYL_REGISTRY_URL")
        && !base.trim().is_empty()
    {
        match zyl_driver::registry::install(&dir, name, version, &base) {
            Ok(index) => println!(
                "fetched {}@{} from {} (key {})",
                index.name,
                index.version,
                base,
                hex_bytes(&index.public_key[..4])
            ),
            Err(error) => {
                eprintln!("zyl add: {error}");
                return exit::DIAGNOSTICS;
            }
        }
    }
    // Resolve now so a missing copy fails before the manifest changes.
    if let Err(message) = project::dependency_hash(&dir, name, &dependency, false) {
        eprintln!("zyl add: {message}");
        return exit::DIAGNOSTICS;
    }
    manifest.dependencies.insert(name.to_string(), dependency);
    let code = save_manifest(&dir, &manifest);
    if code != exit::OK {
        return code;
    }
    cmd_lock(&["--write".to_string()])
}

fn cmd_remove(args: &[String]) -> i32 {
    let [name] = args else {
        return usage_error("`remove` takes exactly one dependency name");
    };
    let (dir, mut manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    if manifest.dependencies.remove(name.as_str()).is_none() {
        eprintln!("zyl remove: no dependency named `{name}`");
        return exit::DIAGNOSTICS;
    }
    let code = save_manifest(&dir, &manifest);
    if code != exit::OK {
        return code;
    }
    cmd_lock(&["--write".to_string()])
}

fn cmd_tree(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`tree` does not take `{arg}`"));
    }
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    println!("{} {}", manifest.name, manifest.version);
    let mut seen = std::collections::HashSet::new();
    print_tree(&dir, &manifest, "", &mut seen);
    exit::OK
}

fn print_tree(
    dir: &Path,
    manifest: &zyl_manifest::Manifest,
    indent: &str,
    seen: &mut std::collections::HashSet<String>,
) {
    for (name, dependency) in &manifest.dependencies {
        match dependency {
            zyl_manifest::Dependency::Registry(version) => {
                println!("{indent}{name} {version} (registry)");
            }
            zyl_manifest::Dependency::Path(relative) => {
                let dep_dir = dir.join(relative);
                let version = std::fs::read_to_string(dep_dir.join("zyl.toml"))
                    .ok()
                    .and_then(|text| zyl_manifest::Manifest::parse(&text).ok())
                    .map(|inner| inner.version)
                    .unwrap_or_else(|| "0.0.0".to_string());
                println!("{indent}{name} {version} (path:{})", relative.display());
                let key = dep_dir
                    .canonicalize()
                    .unwrap_or(dep_dir.clone())
                    .display()
                    .to_string();
                if seen.insert(key)
                    && let Ok(text) = std::fs::read_to_string(dep_dir.join("zyl.toml"))
                    && let Ok(inner) = zyl_manifest::Manifest::parse(&text)
                {
                    print_tree(&dep_dir, &inner, &format!("{indent}  "), seen);
                }
            }
        }
    }
}

fn cmd_why(args: &[String]) -> i32 {
    let [name] = args else {
        return usage_error("`why` takes exactly one dependency name");
    };
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    let mut chain = vec![manifest.name.clone()];
    if why_search(
        &dir,
        &manifest,
        name,
        &mut chain,
        &mut std::collections::HashSet::new(),
    ) {
        println!("{}", chain.join(" -> "));
        exit::OK
    } else {
        eprintln!("zyl why: `{name}` is not in the dependency graph");
        exit::DIAGNOSTICS
    }
}

fn why_search(
    dir: &Path,
    manifest: &zyl_manifest::Manifest,
    target: &str,
    chain: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
) -> bool {
    for (name, dependency) in &manifest.dependencies {
        if name == target {
            chain.push(name.clone());
            return true;
        }
        if let zyl_manifest::Dependency::Path(relative) = dependency {
            let dep_dir = dir.join(relative);
            let key = dep_dir
                .canonicalize()
                .unwrap_or(dep_dir.clone())
                .display()
                .to_string();
            if !seen.insert(key) {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(dep_dir.join("zyl.toml"))
                && let Ok(inner) = zyl_manifest::Manifest::parse(&text)
            {
                chain.push(name.clone());
                if why_search(&dep_dir, &inner, target, chain, seen) {
                    return true;
                }
                chain.pop();
            }
        }
    }
    false
}

fn cmd_outdated(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`outdated` does not take `{arg}`"));
    }
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    let mut any = false;
    for (name, dependency) in &manifest.dependencies {
        let zyl_manifest::Dependency::Registry(current) = dependency else {
            continue;
        };
        let registry = project::registry_dir(&dir).join(name);
        let mut versions: Vec<String> = std::fs::read_dir(&registry)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        versions.sort();
        if let Some(latest) = versions.last()
            && latest != current
        {
            println!("{name} {current} -> {latest}");
            any = true;
        }
    }
    if !any {
        println!("outdated: all dependencies up to date");
    }
    exit::OK
}

fn cmd_vendor(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`vendor` does not take `{arg}`"));
    }
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    for (name, dependency) in &manifest.dependencies {
        let source = match dependency {
            zyl_manifest::Dependency::Path(relative) => dir.join(relative),
            zyl_manifest::Dependency::Registry(version) => {
                match project::registry_source(&dir, name, version) {
                    Some(source) => source,
                    None => {
                        eprintln!("zyl vendor: `{name}@{version}` not in the local registry");
                        return exit::DIAGNOSTICS;
                    }
                }
            }
        };
        let dest = dir.join("vendor").join(name);
        if let Err(message) = copy_tree(&source, &dest) {
            eprintln!("zyl vendor: {message}");
            return exit::INTERNAL;
        }
        println!("vendored {name}");
    }
    exit::OK
}

fn copy_tree(source: &Path, dest: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dest)
        .map_err(|error| format!("cannot create `{}`: {error}", dest.display()))?;
    for entry in std::fs::read_dir(source)
        .map_err(|error| format!("cannot read `{}`: {error}", source.display()))?
        .flatten()
    {
        let from = entry.path();
        let to = dest.join(entry.file_name());
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .map_err(|error| format!("cannot copy `{}`: {error}", from.display()))?;
        }
    }
    Ok(())
}

fn cmd_audit(args: &[String]) -> i32 {
    if let Some(arg) = args.first() {
        return usage_error(&format!("`audit` does not take `{arg}`"));
    }
    let (dir, manifest) = match load_project() {
        Ok(found) => found,
        Err(code) => return code,
    };
    // Tamper check: recomputed hashes must match the lockfile.
    if let Err(message) = project::lock_check(&dir, &manifest) {
        eprintln!("zyl audit: {message}");
        return exit::DIAGNOSTICS;
    }
    let sbom_path = match project::write_sbom(&dir, &manifest) {
        Ok(path) => path,
        Err(message) => {
            eprintln!("zyl audit: {message}");
            return exit::INTERNAL;
        }
    };
    // Advisory check over every locked package (direct + transitive).
    let advisories = match project::load_advisories() {
        Ok(advisories) => advisories,
        Err(message) => {
            eprintln!("zyl audit: {message}");
            return exit::INTERNAL;
        }
    };
    if advisories.is_empty() {
        println!(
            "audit: OK, {} dependencies, no advisories, SBOM written to {}",
            manifest.dependencies.len(),
            sbom_path.display()
        );
        return exit::OK;
    }
    let packages = match project::generate_lock(&dir, &manifest, false) {
        Ok(packages) => packages,
        Err(message) => {
            eprintln!("zyl audit: {message}");
            return exit::INTERNAL;
        }
    };
    let matches = match project::audit_matches(&packages, &advisories) {
        Ok(matches) => matches,
        Err(message) => {
            eprintln!("zyl audit: {message}");
            return exit::INTERNAL;
        }
    };
    if matches.is_empty() {
        println!(
            "audit: OK, {} dependencies locked, no matching advisories ({} advisories checked), SBOM written to {}",
            packages.len(),
            advisories.len(),
            sbom_path.display()
        );
        exit::OK
    } else {
        let mut affected: Vec<String> = Vec::new();
        for (advisory, package) in &matches {
            println!(
                "advisory: {} ({}) affects {}@{} [{}]: {}",
                advisory.id,
                advisory.severity,
                package.name,
                package.version,
                advisory.affected,
                advisory.summary
            );
            let key = format!("{}@{}", package.name, package.version);
            if !affected.contains(&key) {
                affected.push(key);
            }
        }
        println!(
            "audit: FAIL, {} advisories affect {} locked dependencies, SBOM written to {}",
            matches.len(),
            affected.len(),
            sbom_path.display()
        );
        exit::DIAGNOSTICS
    }
}

fn cmd_cache(args: &[String]) -> i32 {
    let [sub] = args else {
        return usage_error("`cache` takes a subcommand (`verify`)");
    };
    match sub.as_str() {
        "verify" => {
            let (dir, manifest) = match load_project() {
                Ok(found) => found,
                Err(code) => return code,
            };
            let key = zyl_cache::cache_key(&cache_parts(&dir, &manifest));
            let entry = dir.join(".zyl").join("cache").join("expected_key");
            match std::fs::read_to_string(&entry) {
                Ok(recorded) if recorded.trim() == key => {
                    println!("cache: verified {key}");
                    exit::OK
                }
                Ok(recorded) => {
                    eprintln!(
                        "zyl cache: recorded key {} does not match recomputed {key}",
                        recorded.trim()
                    );
                    exit::DIAGNOSTICS
                }
                Err(_) => {
                    if let Some(parent) = entry.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match std::fs::write(&entry, format!("{key}\n")) {
                        Ok(()) => {
                            println!("cache: recorded {key}");
                            exit::OK
                        }
                        Err(error) => {
                            eprintln!("zyl cache: cannot write cache entry: {error}");
                            exit::INTERNAL
                        }
                    }
                }
            }
        }
        other => usage_error(&format!("unknown cache subcommand `{other}` (verify)")),
    }
}

fn cmd_release(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        return usage_error("`release` takes a subcommand (`keygen`, `sign`, `verify`)");
    };
    match sub {
        "keygen" => match zyl_driver::release::keygen() {
            Ok((seed, public)) => {
                println!("secret-key {}", hex_bytes(&seed));
                println!("public-key {}", hex_bytes(&public));
                println!(
                    "keep the secret key offline; put the public key in ZYL_TRUSTED_KEYS or zyl.toml"
                );
                exit::OK
            }
            Err(error) => {
                eprintln!("zyl release: cannot read OS entropy: {error}");
                exit::INTERNAL
            }
        },
        "sign" => {
            let mut file: Option<&str> = None;
            let mut key: Option<&str> = None;
            let mut out: Option<&str> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--key" => {
                        key = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    "--out" => {
                        out = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown sign flag `{other}`"));
                    }
                    other => {
                        if file.is_some() {
                            return usage_error("`release sign` takes one archive");
                        }
                        file = Some(other);
                        index += 1;
                    }
                }
            }
            let (Some(file), Some(key)) = (file, key) else {
                return usage_error(
                    "usage: zyl release sign <archive> --key <seed-hex> [--out <sig>]",
                );
            };
            let path = Path::new(file);
            match zyl_driver::release::sign_file(path, key, out.map(Path::new)) {
                Ok(sig) => {
                    println!("signed {} -> {}", path.display(), sig.display());
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl release: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        "verify" => {
            let mut file: Option<&str> = None;
            let mut sig: Option<&str> = None;
            let mut public: Option<&str> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--sig" => {
                        sig = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    "--public-key" => {
                        public = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown verify flag `{other}`"));
                    }
                    other => {
                        if file.is_some() {
                            return usage_error("`release verify` takes one archive");
                        }
                        file = Some(other);
                        index += 1;
                    }
                }
            }
            let Some(file) = file else {
                return usage_error(
                    "usage: zyl release verify <archive> [--sig <sig>] [--public-key <hex>]",
                );
            };
            match zyl_driver::release::verify_file(Path::new(file), sig.map(Path::new), public) {
                Ok(record) => {
                    println!(
                        "verified {} (sha256 {}, key {})",
                        file,
                        record.sha256,
                        hex_bytes(&record.public_key[..4])
                    );
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl release: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        other => usage_error(&format!(
            "unknown release subcommand `{other}` (keygen, sign, verify)"
        )),
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn cmd_registry(args: &[String]) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        return usage_error("`registry` takes a subcommand (`serve`, `publish`, `yank`, `list`)");
    };
    match sub {
        "serve" => {
            let mut dir: Option<&str> = None;
            let mut addr = "127.0.0.1:7878".to_string();
            let mut tls_cert: Option<String> = None;
            let mut tls_key: Option<String> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--addr" => {
                        let Some(value) = args.get(index + 1) else {
                            return usage_error("`--addr` needs a value");
                        };
                        addr = value.clone();
                        index += 2;
                    }
                    "--tls-cert" => {
                        let Some(value) = args.get(index + 1) else {
                            return usage_error("`--tls-cert` needs a path");
                        };
                        tls_cert = Some(value.clone());
                        index += 2;
                    }
                    "--tls-key" => {
                        let Some(value) = args.get(index + 1) else {
                            return usage_error("`--tls-key` needs a path");
                        };
                        tls_key = Some(value.clone());
                        index += 2;
                    }
                    other if other.starts_with("--tls-cert=") => {
                        tls_cert = Some(other["--tls-cert=".len()..].to_string());
                        index += 1;
                    }
                    other if other.starts_with("--tls-key=") => {
                        tls_key = Some(other["--tls-key=".len()..].to_string());
                        index += 1;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown serve flag `{other}`"));
                    }
                    other => {
                        if dir.is_some() {
                            return usage_error("`registry serve` takes one directory");
                        }
                        dir = Some(other);
                        index += 1;
                    }
                }
            }
            let Some(dir) = dir else {
                return usage_error(
                    "usage: zyl registry serve <dir> [--addr <host:port>] [--tls-cert <pem>] [--tls-key <pem>]",
                );
            };
            if (tls_cert.is_some() || tls_key.is_some())
                && let (Some(cert), Some(key)) = (&tls_cert, &tls_key)
            {
                // SAFETY: CLI startup before serving; tests set these
                // around `start` the same way.
                unsafe {
                    std::env::set_var("ZYL_REGISTRY_TLS_CERT", cert);
                    std::env::set_var("ZYL_REGISTRY_TLS_KEY", key);
                }
            } else if tls_cert.is_some() || tls_key.is_some() {
                return usage_error("`registry serve` needs both --tls-cert and --tls-key");
            }
            match zyl_driver::registry::start(Path::new(dir), &addr) {
                Ok((bound, _stop)) => {
                    let tls_on = tls_cert.is_some()
                        || std::env::var_os("ZYL_REGISTRY_TLS_CERT").is_some_and(|v| !v.is_empty());
                    let scheme = if tls_on { "https" } else { "http" };
                    println!("serving {dir} on {scheme}://{bound} (Ctrl+C to stop)");
                    loop {
                        std::thread::park();
                    }
                }
                Err(error) => {
                    eprintln!("zyl registry: {error}");
                    exit::INTERNAL
                }
            }
        }
        "publish" => {
            let mut dir: Option<&str> = None;
            let mut key: Option<&str> = None;
            let mut root: Option<&str> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--key" => {
                        key = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    "--registry" => {
                        root = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown publish flag `{other}`"));
                    }
                    other => {
                        if dir.is_some() {
                            return usage_error("`registry publish` takes one directory");
                        }
                        dir = Some(other);
                        index += 1;
                    }
                }
            }
            let Some(dir) = dir else {
                return usage_error(
                    "usage: zyl registry publish <dir> --key <seed-hex> [--registry <dir>]",
                );
            };
            let root = match root {
                Some(root) => PathBuf::from(root),
                None => match std::env::var_os("ZYL_REGISTRY") {
                    Some(value) if !value.is_empty() => PathBuf::from(value),
                    _ => PathBuf::from(dir).join(".zyl").join("registry"),
                },
            };
            let seed = match key {
                Some(key) => key,
                None => {
                    return usage_error(
                        "usage: zyl registry publish <dir> --key <seed-hex> [--registry <dir>]",
                    );
                }
            };
            match zyl_driver::registry::publish(Path::new(dir), &root, seed) {
                Ok(index) => {
                    println!(
                        "published {}@{} ({} files, key {}) to {}",
                        index.name,
                        index.version,
                        index.files.len(),
                        hex_bytes(&index.public_key[..4]),
                        root.display()
                    );
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl registry: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        "yank" => {
            let mut spec: Option<&str> = None;
            let mut root: Option<&str> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--registry" => {
                        root = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown yank flag `{other}`"));
                    }
                    other => {
                        if spec.is_some() {
                            return usage_error("`registry yank` takes one `name@version`");
                        }
                        spec = Some(other);
                        index += 1;
                    }
                }
            }
            let Some(spec) = spec else {
                return usage_error("usage: zyl registry yank <name@version> [--registry <dir>]");
            };
            let Some((name, version)) = spec.split_once('@') else {
                return usage_error("`registry yank` takes `name@version`");
            };
            let root = match root {
                Some(root) => PathBuf::from(root),
                None => match std::env::var_os("ZYL_REGISTRY") {
                    Some(value) if !value.is_empty() => PathBuf::from(value),
                    _ => std::env::current_dir()
                        .unwrap_or_default()
                        .join(".zyl")
                        .join("registry"),
                },
            };
            match zyl_driver::registry::yank(&root, name, version) {
                Ok(()) => {
                    println!("yanked {name}@{version} (bytes retained)");
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl registry: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        "rotate" => {
            let mut name: Option<&str> = None;
            let mut key: Option<&str> = None;
            let mut root: Option<&str> = None;
            let mut index = 1;
            while index < args.len() {
                match args[index].as_str() {
                    "--key" => {
                        key = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    "--registry" => {
                        root = args.get(index + 1).map(String::as_str);
                        index += 2;
                    }
                    other if other.starts_with("--") => {
                        return usage_error(&format!("unknown rotate flag `{other}`"));
                    }
                    other => {
                        if name.is_some() {
                            return usage_error("`registry rotate` takes one package name");
                        }
                        name = Some(other);
                        index += 1;
                    }
                }
            }
            let (Some(name), Some(key)) = (name, key) else {
                return usage_error(
                    "usage: zyl registry rotate <name> --key <new-seed-hex> [--registry <dir>]",
                );
            };
            let root = match root {
                Some(root) => PathBuf::from(root),
                None => match std::env::var_os("ZYL_REGISTRY") {
                    Some(value) if !value.is_empty() => PathBuf::from(value),
                    _ => std::env::current_dir()
                        .unwrap_or_default()
                        .join(".zyl")
                        .join("registry"),
                },
            };
            match zyl_driver::registry::rotate_key(&root, name, key) {
                Ok((versions, public_key)) => {
                    println!(
                        "rotated {name} ({} version{}, key {}); add the new key to \
                         .zyl/trusted_keys on clients and remove the old one once migrated",
                        versions.len(),
                        if versions.len() == 1 { "" } else { "s" },
                        hex_bytes(&public_key)
                    );
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl registry: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        "list" => {
            let root = match args.get(1) {
                Some(root) => PathBuf::from(root),
                None => match std::env::var_os("ZYL_REGISTRY") {
                    Some(value) if !value.is_empty() => PathBuf::from(value),
                    _ => std::env::current_dir()
                        .unwrap_or_default()
                        .join(".zyl")
                        .join("registry"),
                },
            };
            match zyl_driver::registry::local_index(&root) {
                Ok(packages) => {
                    for (name, versions) in packages {
                        println!("{name}: {}", versions.join(", "));
                    }
                    exit::OK
                }
                Err(error) => {
                    eprintln!("zyl registry: {error}");
                    exit::DIAGNOSTICS
                }
            }
        }
        other => usage_error(&format!(
            "unknown registry subcommand `{other}` (serve, publish, yank, rotate, list)"
        )),
    }
}

fn cache_parts(dir: &Path, manifest: &zyl_manifest::Manifest) -> zyl_cache::CacheKeyParts {
    let src = dir.join("src");
    let source_hash = if src.is_dir() {
        zyl_cache::hash_tree(&src)
    } else {
        String::new()
    };
    let mut dependency_hashes = std::collections::BTreeMap::new();
    if let Ok(packages) = project::generate_lock(dir, manifest, false) {
        for package in packages {
            dependency_hashes.insert(package.name, package.hash);
        }
    }
    zyl_cache::CacheKeyParts {
        source_hash,
        flags: String::new(),
        compiler_version: doctor::ZYL_VERSION.to_string(),
        target: run::host_triple(),
        runtime_version: doctor::ZYL_VERSION.to_string(),
        dependency_hashes,
    }
}

fn cmd_query(args: &[String]) -> i32 {
    let mut json = false;
    let mut positional: Vec<&str> = Vec::new();
    for arg in args {
        if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            return usage_error(&format!("`query` does not take `{arg}`"));
        } else {
            positional.push(arg);
        }
    }
    let Some(kind) = positional.first().copied() else {
        return usage_error("`query` takes a kind: callers, impls, effects, or type");
    };
    let target = match positional.get(1) {
        Some(target) => *target,
        None => return usage_error(&format!("`query {kind}` takes a target")),
    };
    let result = match kind {
        "callers" | "impls" | "effects" => {
            let path = positional
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            match kind {
                "callers" => query::callers(&path, target),
                "impls" => query::impls(&path, target),
                _ => query::effects(&path, target),
            }
        }
        "type" | "why-type" => {
            let Some((file, offset)) = target.rsplit_once(':') else {
                return usage_error("`query type` takes `<file>:<byte-offset>`");
            };
            let Ok(offset) = offset.parse::<u32>() else {
                return usage_error("`query type` offset must be a byte offset");
            };
            if kind == "why-type" {
                query::why_type(Path::new(file), file, offset)
            } else {
                query::type_at(Path::new(file), file, offset)
            }
        }
        other => return usage_error(&format!("unknown query kind `{other}`")),
    };
    let (map, hits) = match result {
        Ok(found) => found,
        Err(message) => {
            eprintln!("zyl query: {message}");
            return exit::DIAGNOSTICS;
        }
    };
    if json {
        let objects: Vec<String> = hits
            .iter()
            .map(|hit| query::hit_to_json(hit, &map))
            .collect();
        println!("[{}]", objects.join(","));
    } else {
        for hit in &hits {
            match &hit.span {
                Some(span) => {
                    let (line, col) = map.line_col(*span);
                    println!(
                        "{}:{}:{} {} {}",
                        map.name(*span),
                        line,
                        col,
                        hit.label,
                        hit.detail
                    );
                }
                None => println!("{} {}", hit.label, hit.detail),
            }
        }
    }
    exit::OK
}

fn cmd_explain(args: &[String]) -> i32 {
    let [code] = args else {
        return usage_error("`explain` takes exactly one diagnostic code");
    };
    match explain::explain(code) {
        Some(page) => {
            println!("{page}");
            exit::OK
        }
        None => {
            eprintln!("zyl explain: unknown diagnostic code `{code}`");
            exit::DIAGNOSTICS
        }
    }
}

fn cmd_fix(args: &[String]) -> i32 {
    let [path] = args else {
        return usage_error("`fix` takes exactly one file");
    };
    let path = PathBuf::from(path);
    // Containment: never write outside the workspace (cwd).
    let Ok(canonical) = path.canonicalize() else {
        eprintln!("zyl fix: cannot read `{}`", path.display());
        return exit::DIAGNOSTICS;
    };
    let cwd = std::env::current_dir().unwrap_or_default();
    let Ok(cwd) = cwd.canonicalize() else {
        eprintln!("zyl fix: cannot resolve the workspace directory");
        return exit::INTERNAL;
    };
    if !canonical.starts_with(&cwd) {
        eprintln!(
            "zyl fix: refusing to write `{}` outside the workspace",
            path.display()
        );
        return exit::USAGE;
    }

    let display = path.display().to_string();
    let mut applied = 0usize;
    loop {
        if applied >= 16 {
            eprintln!("zyl fix: stopped after 16 fixes; issues remain");
            return exit::DIAGNOSTICS;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("zyl fix: cannot read `{display}`: {error}");
                return exit::DIAGNOSTICS;
            }
        };
        let (map, diagnostics) = check::check_path(&path);
        let Some(diagnostic) = diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.fix.is_some())
            .find(|diagnostic| {
                diagnostic.fix.as_ref().unwrap().edits.iter().all(|edit| {
                    map.name(edit.span) == display && map.get(edit.span.file).text() == text
                })
            })
        else {
            if applied == 0 {
                eprintln!("zyl fix: no structured fix available for `{display}`");
                return exit::DIAGNOSTICS;
            }
            println!("fixed {applied} issue(s) in {display}");
            return if diagnostics.iter().any(|d| d.is_error()) {
                exit::DIAGNOSTICS
            } else {
                exit::OK
            };
        };
        let fix = diagnostic.fix.as_ref().expect("fix checked above");
        let new_text = match fix::apply_fix(&text, fix) {
            Ok(new_text) => new_text,
            Err(message) => {
                eprintln!("zyl fix: refusing to apply fix in `{display}`: {message}");
                return exit::DIAGNOSTICS;
            }
        };
        if new_text == text {
            eprintln!("zyl fix: fix in `{display}` made no change");
            return exit::DIAGNOSTICS;
        }
        if let Err(error) = std::fs::write(&path, &new_text) {
            eprintln!("zyl fix: cannot write `{display}`: {error}");
            return exit::INTERNAL;
        }
        applied += 1;
    }
}

fn print_usage() {
    println!(
        "zyl {} — the Zyl compiler

usage:
  zyl doctor [--json]
  zyl check <file>... [--json] [--level=check|strict|prove]
  zyl bindgen <header.h>
  zyl fmt <file> [--check] [--stdout]
  zyl run [--engine=native|jit|interp] [--workers=N] [--link-lib=<path>] <file> [--json]
  zyl test [--engine=native|jit|interp] [--workers=N] [--link-lib=<path>] <dir-or-file> [--json]
  zyl doc [--check] [dir]
  zyl fix <file>
  zyl explain <CODE>
  zyl query <callers|impls|effects> <target> [file-or-dir] [--json]
  zyl query type <file>:<byte-offset> [--json]
  zyl completions <bash|zsh|fish|powershell>
  zyl man
  zyl grammar
  zyl lsp
  zyl build <file> [-o <path>] [--release] [--debug-info] [--unchecked] [--link-lib=<path>] [--json] [--locked] [--offline] [--emit=obj|llvm-ir|mir] [--sanitize=address]
  zyl new <name>
  zyl lock [--check]
  zyl add <name@version|name@path>
  zyl remove <name>
  zyl tree
  zyl why <name>
  zyl outdated
  zyl vendor
  zyl audit
  zyl release keygen
  zyl release sign <archive> --key <seed-hex> [--out <sig>]
  zyl release verify <archive> [--sig <sig>] [--public-key <hex>]
  zyl registry serve <dir> [--addr <host:port>] [--tls-cert <pem>] [--tls-key <pem>]
  zyl registry publish <dir> --key <seed-hex> [--registry <dir>]
  zyl registry yank <name@version> [--registry <dir>]
  zyl registry rotate <name> --key <new-seed-hex> [--registry <dir>]
  zyl registry list [<dir>]
  zyl cache verify",
        doctor::ZYL_VERSION
    );
}
