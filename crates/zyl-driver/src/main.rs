use std::io::Write;
use std::path::{Path, PathBuf};

use zyl_common::{
    Diagnostic, SourceMap, Span, json::diagnostic_to_json, json::quote, render::render_human,
};
use zyl_driver::{check, complete, doc, doctor, exit, explain, fix, format, link, query, run};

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

/// JSON surface for `run`: program output passes through as-is, then
/// one schema-1 envelope line reports the exit code and stderr.
fn finish_outcome_json(result: Result<run::Outcome, run::Failure>) -> i32 {
    match result {
        Ok(outcome) => {
            if let Some(stdout) = &outcome.stdout {
                print!("{stdout}");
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
                print!("{stdout}");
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

fn cmd_run(args: &[String]) -> i32 {
    let mut engine = run::Engine::Native;
    let mut engine_seen = false;
    let mut json = false;
    let mut path: Option<PathBuf> = None;
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--engine=") {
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
        } else if arg == "--json" {
            json = true;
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
    let Some(path) = path else {
        return usage_error("`run` takes exactly one file");
    };
    let result = run::run_path(&path, engine, None);
    if json {
        finish_outcome_json(result)
    } else {
        finish_outcome(result)
    }
}

fn cmd_test(args: &[String]) -> i32 {
    let mut engine = run::Engine::Native;
    let mut json = false;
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
        } else if arg == "--json" {
            json = true;
        } else if arg.starts_with('-') {
            return usage_error(&format!("`test` does not take `{arg}`"));
        } else if path.is_none() {
            path = Some(PathBuf::from(arg));
        } else {
            return usage_error("`test` takes exactly one directory or file");
        }
        index += 1;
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
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut entries: Vec<String> = Vec::new();
    for file in &files {
        let display = file.display().to_string();
        match run::run_path(file, engine, Some(&[])) {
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
    let mut mode = run::EmitMode::Binary;
    let mut release = false;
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
            "--json" => json = true,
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
    let Some(path) = path else {
        return usage_error("`build` takes exactly one file");
    };
    let _ = link::find_runtime_archive;
    let result = run::build_path(&path, mode, out, release, sanitize);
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
        "type" => {
            let Some((file, offset)) = target.rsplit_once(':') else {
                return usage_error("`query type` takes `<file>:<byte-offset>`");
            };
            let Ok(offset) = offset.parse::<u32>() else {
                return usage_error("`query type` offset must be a byte offset");
            };
            query::type_at(Path::new(file), file, offset)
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
  zyl run [--engine=native|jit|interp] <file> [--json]
  zyl test [--engine=native|jit|interp] <dir-or-file> [--json]
  zyl doc [--check] [dir]
  zyl fix <file>
  zyl explain <CODE>
  zyl query <callers|impls|effects> <target> [file-or-dir] [--json]
  zyl query type <file>:<byte-offset> [--json]
  zyl completions <bash|zsh|fish|powershell>
  zyl man
  zyl grammar
  zyl lsp
  zyl build <file> [-o <path>] [--release] [--json] [--emit=obj|llvm-ir|mir] [--sanitize=address]",
        doctor::ZYL_VERSION
    );
}
