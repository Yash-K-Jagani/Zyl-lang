//! `zyl run` / `zyl build`: load, check, lower, then execute or link.
//!
//! Engines: `interp` (MIR interpreter oracle), `native` (object →
//! rust-lld → execute, the default), and `jit` (ORC LLJIT in-process:
//! the object is handed to LLJIT and `zyl_main` is called directly,
//! with `zyl-runtime` host symbols supplied as absolute symbols;
//! explicit stdin bytes fall back to the native path with a note).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use zyl_codegen::capi::OptLevel;
use zyl_codegen::emit::{CompileOptions, EmitKind, compile_to_file, compile_to_ir};
use zyl_common::{Diagnostic, SourceMap};
use zyl_mir::{Program, lower_graph};
use zyl_sema::module::ModuleGraph;

use crate::doctor::TARGET;
use crate::link;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Engine {
    Native,
    Jit,
    Interp,
}

impl Engine {
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "native" => Engine::Native,
            "jit" => Engine::Jit,
            "interp" => Engine::Interp,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EmitMode {
    Binary,
    Object,
    LlvmIr,
    Mir,
}

pub struct Outcome {
    pub exit_code: i32,
    /// Stdout already produced (interp engine / IR / MIR modes).
    pub stdout: Option<String>,
    pub stderr: String,
}

pub fn host_triple() -> String {
    // A GNU-built driver normally emits windows-gnu objects (MinGW CRT
    // symbol names). `ZYL_LINKER=msvc` pairs with the MSVC runtime, so
    // target windows-msvc for that link even from a gnu build.
    if cfg!(windows)
        && TARGET.contains("gnu")
        && matches!(
            std::env::var("ZYL_LINKER").as_deref(),
            Ok("msvc" | "lld-link")
        )
    {
        return TARGET.replace("gnu", "msvc");
    }
    TARGET.to_string()
}

pub enum Failure {
    Diagnostics(SourceMap, Vec<Diagnostic>),
    Internal(String),
}

/// Load the crate at `path` plus only the standard-library modules
/// its sources actually reference (`std::<name>` paths, followed
/// transitively through included std sources). Avoids parsing,
/// checking, and lowering the whole embedded stdlib — e.g. the
/// 438-line JSON parser — for programs that never mention it.
/// Anything the scan cannot attribute to one module (`std::*`, a
/// bare `std` in a `use`, ...) conservatively loads everything, and
/// query/LSP paths keep using `load_with_std` for completions.
///
/// The checker's sync/thread/rc intrinsic registration is
/// per-module, so loading e.g. only `std::thread` still registers
/// nursery methods. Query/LSP paths keep the full stdlib via
/// `load_with_std` for completions.
pub(crate) fn load_graph(path: &Path) -> ModuleGraph {
    let (mut graph, _load_diagnostics) = zyl_sema::load(path);
    let std_sources = zyl_stdlib::sources();
    let needed = referenced_std_modules(
        graph.files.iter().map(|file| file.source.as_str()),
        &std_sources,
    );
    let filtered: Vec<(Vec<String>, &'static str)> = std_sources
        .into_iter()
        .filter(|(segments, _)| needed.contains(segments))
        .collect();
    graph.add_std_modules(&filtered);
    graph
}

/// The set of std module paths referenced by `texts` (transitively
/// through the referenced std sources themselves).
fn referenced_std_modules<'a>(
    texts: impl Iterator<Item = &'a str>,
    std_sources: &[(Vec<String>, &'static str)],
) -> std::collections::HashSet<Vec<String>> {
    use std::collections::HashSet;
    let all: HashSet<Vec<String>> = std_sources
        .iter()
        .map(|(segments, _)| segments.clone())
        .collect();
    let mut needed: HashSet<Vec<String>> = HashSet::new();
    let mut queue: Vec<&str> = texts.collect();
    if queue.iter().any(|text| std_scan(text).all) {
        return all;
    }
    while let Some(text) = queue.pop() {
        let scan = std_scan(text);
        if scan.all {
            return all;
        }
        for chain in scan.chains {
            for (segments, source) in std_sources {
                // `std` is the shared first segment; the rest of the
                // written chain must prefix the module path.
                let tail = &segments[1..];
                if chain.len() >= tail.len()
                    && chain[..tail.len()] == *tail
                    && !needed.contains(segments)
                {
                    needed.insert(segments.clone());
                    queue.push(source);
                }
            }
        }
    }
    needed
}

/// One text's `std::…` references: ident chains after `std::`
/// (`std::set::Set` → `["set", "Set"]`), plus `all` for wildcards
/// and unattributable uses. String/char literals and comments are
/// not tokenized away — a mention there only over-loads std, which
/// is the safe direction.
struct StdScan {
    chains: Vec<Vec<String>>,
    all: bool,
}

fn std_scan(text: &str) -> StdScan {
    let bytes = text.as_bytes();
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut scan = StdScan {
        chains: Vec::new(),
        all: false,
    };
    let mut i = 0;
    while i + 3 <= bytes.len() {
        if &bytes[i..i + 3] != b"std"
            || (i > 0 && is_ident(bytes[i - 1]))
            || (i + 3 < bytes.len() && is_ident(bytes[i + 3]))
        {
            i += 1;
            continue;
        }
        let mut j = i + 3;
        let mut chain: Vec<String> = Vec::new();
        let mut saw_path = false;
        loop {
            let mut k = j;
            while k < bytes.len() && (bytes[k] == b' ' || bytes[k] == b'\t') {
                k += 1;
            }
            if !(k + 1 < bytes.len() && bytes[k] == b':' && bytes[k + 1] == b':') {
                break;
            }
            saw_path = true;
            let mut m = k + 2;
            while m < bytes.len() && (bytes[m] == b' ' || bytes[m] == b'\t') {
                m += 1;
            }
            if m < bytes.len() && bytes[m] == b'*' {
                scan.all = true;
                j = m + 1;
                break;
            }
            let start = m;
            while m < bytes.len() && is_ident(bytes[m]) {
                m += 1;
            }
            if m == start {
                scan.all = true;
                break;
            }
            chain.push(text[start..m].to_string());
            j = m;
        }
        if saw_path && chain.is_empty() && !scan.all {
            scan.all = true;
        }
        if !saw_path {
            // A bare `std` that is not a path head (a local binding,
            // a field, ...) — unless it stands alone as a `use`
            // target, which a following `;`/newline hints at only
            // unreliably, so just record nothing: `std::x` uses are
            // picked up at their own occurrence.
            i = j.max(i + 3);
            continue;
        }
        if !chain.is_empty() {
            scan.chains.push(chain);
        }
        i = j.max(i + 3);
    }
    scan
}

fn load_and_lower(path: &Path) -> Result<(ModuleGraph, Program), Failure> {
    let graph = load_graph(path);
    match lower_graph(&graph) {
        Ok(program) => Ok((graph, program)),
        Err(diagnostics) => Err(Failure::Diagnostics(graph.source_map.clone(), diagnostics)),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    // The pid separates processes; the counter separates threads
    // within one process (the test binaries build native programs in
    // parallel, and two threads landing on the same nanosecond would
    // otherwise share one `main.o` and link each other's object).
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let serial = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "zyl-{tag}-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        serial
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn format_panic(graph: &ModuleGraph, panic: &zyl_interp::Panic) -> String {
    let span = panic.span;
    if (span.file.0 as usize) < graph.source_map.len() {
        let (line, col) = graph.source_map.line_col(span);
        let file = graph.source_map.name(span).to_string();
        format!("{file}:{line}:{col}: panic: {}\n", panic.message)
    } else {
        format!("panic: {}\n", panic.message)
    }
}

pub fn run_path(
    path: &Path,
    engine: Engine,
    stdin_bytes: Option<&[u8]>,
) -> Result<Outcome, Failure> {
    run_path_workers(path, engine, stdin_bytes, 1, &[])
}

/// `run_path` with a deterministic logical worker bound for the interp
/// engine (`--workers`, at least 1). Native/JIT scheduling is the OS's,
/// so callers restrict the flag to interp.
pub fn run_path_workers(
    path: &Path,
    engine: Engine,
    stdin_bytes: Option<&[u8]>,
    workers: usize,
    program_args: &[String],
) -> Result<Outcome, Failure> {
    let (graph, program) = load_and_lower(path)?;
    match engine {
        Engine::Interp => {
            let input: Vec<u8> = match stdin_bytes {
                Some(bytes) => bytes.to_vec(),
                None => {
                    let mut buf = Vec::new();
                    let _ = std::io::stdin().lock().read_to_end(&mut buf);
                    buf
                }
            };
            let mut argv = vec![path.display().to_string()];
            argv.extend(program_args.iter().cloned());
            let env: std::collections::HashMap<String, String> = std::env::vars_os()
                .map(|(k, v)| {
                    (
                        k.to_string_lossy().into_owned(),
                        v.to_string_lossy().into_owned(),
                    )
                })
                .collect();
            // Stage-2a-ii: the interpreter executes poll-transformed
            // async clones (state machines); native/JIT keep the
            // thread-backed lowering of the shared program.
            let program = zyl_mir::poll_transform(&program);
            let mut interp = zyl_interp::Interpreter::new_owned(program, &input)
                .with_workers(workers)
                .with_program_args(argv)
                .with_program_env(env);
            let outcome = interp.run_entry();
            let mut stderr = outcome.stderr.clone();
            if let Some(panic) = outcome.panic.as_ref() {
                stderr.push_str(&format_panic(&graph, panic));
            }
            Ok(Outcome {
                exit_code: outcome.exit_code,
                stdout: Some(outcome.stdout),
                stderr,
            })
        }
        Engine::Native | Engine::Jit => {
            // ORC LLJIT: compile in-process and call `zyl_main` directly
            // when stdin is inherited. With explicit stdin bytes the JIT
            // cannot redirect this process's stdin, so fall back to the
            // native object path (piped stdin) with a note.
            if engine == Engine::Jit && stdin_bytes.is_none() {
                let dir = temp_dir("jit");
                let object = dir.join("main.o");
                let options = CompileOptions {
                    opt: OptLevel::O0,
                    triple: Some(host_triple()),
                    kind: EmitKind::Object,
                    debug_info: false,
                    pgo_generate: None,
                    pgo_profile: None,
                };
                let compiled = compile_to_file(&program, &graph.source_map, &options, &object)
                    .map_err(internal_error);
                let outcome = compiled.and_then(|()| {
                    let bytes = std::fs::read(&object).map_err(|error| {
                        internal_error(format!("cannot read JIT object: {error}"))
                    })?;
                    let symbols = crate::jit_symbols::runtime_symbols();
                    let mut argv_c: Vec<std::ffi::CString> = vec![
                        std::ffi::CString::new(path.display().to_string()).unwrap_or_default(),
                    ];
                    for a in program_args {
                        argv_c.push(std::ffi::CString::new(a.as_str()).unwrap_or_default());
                    }
                    let argv_ptrs: Vec<*const std::ffi::c_char> =
                        argv_c.iter().map(|c| c.as_ptr()).collect();
                    zyl_runtime::zyl_set_args(argv_ptrs.len() as i32, argv_ptrs.as_ptr());
                    let code =
                        zyl_codegen::capi::jit_run_object(&bytes, &symbols).map_err(internal_error);
                    // The CRT `main` normally flushes; do it here.
                    zyl_runtime::zyl_flush();
                    code
                });
                let _ = std::fs::remove_dir_all(&dir);
                return Ok(Outcome {
                    exit_code: outcome?,
                    stdout: None,
                    stderr: String::new(),
                });
            }
            let note = if engine == Engine::Jit {
                "zyl: note: explicit stdin needs the native object path; ORC JIT uses inherited stdin\n"
                    .to_string()
            } else {
                String::new()
            };
            let dir = temp_dir("run");
            let object = dir.join("main.o");
            let exe = dir.join(if cfg!(windows) {
                "program.exe"
            } else {
                "program"
            });
            let options = CompileOptions {
                opt: OptLevel::O0,
                triple: Some(host_triple()),
                kind: EmitKind::Object,
                debug_info: false,
                pgo_generate: None,
                pgo_profile: None,
            };
            compile_to_file(&program, &graph.source_map, &options, &object)
                .map_err(internal_error)?;
            link::link(&object, &exe, false).map_err(internal_error)?;
            let mut command = Command::new(&exe);
            command.args(program_args);
            if stdin_bytes.is_some() {
                command.stdin(Stdio::piped());
            }
            let mut child = command.spawn().map_err(|error| {
                internal_error(format!("cannot run `{}`: {error}", exe.display()))
            })?;
            if let Some(bytes) = stdin_bytes
                && let Some(mut stdin) = child.stdin.take()
            {
                let _ = stdin.write_all(bytes);
            }
            let status = child
                .wait()
                .map_err(|error| internal_error(error.to_string()))?;
            let code = exit_code_of(status);
            let _ = std::fs::remove_dir_all(&dir);
            Ok(Outcome {
                exit_code: code,
                stdout: None,
                stderr: note,
            })
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_path(
    path: &Path,
    mode: EmitMode,
    out: Option<PathBuf>,
    release: bool,
    debug_info: bool,
    pgo_generate: Option<String>,
    pgo_profile: Option<String>,
    sanitize: Option<String>,
) -> Result<Outcome, Failure> {
    let (graph, program) = load_and_lower(path)?;
    let opt = if release { OptLevel::O3 } else { OptLevel::O2 };
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "main".to_string());
    match mode {
        EmitMode::Mir => Ok(Outcome {
            exit_code: 0,
            // Only the entry-reachable slice: seeding lowers every
            // std function, and dumping all of them made this the
            // slowest, largest output for a 9-line program.
            stdout: Some(match program.entry {
                Some(entry) => program.to_text_reachable_from(&[entry]),
                None => program.to_text(),
            }),
            stderr: String::new(),
        }),
        EmitMode::LlvmIr => {
            let options = CompileOptions {
                opt,
                triple: Some(host_triple()),
                kind: EmitKind::Ir,
                debug_info,
                pgo_generate: pgo_generate.clone(),
                pgo_profile: pgo_profile.clone(),
            };
            let ir =
                compile_to_ir(&program, &graph.source_map, &options).map_err(internal_error)?;
            Ok(Outcome {
                exit_code: 0,
                stdout: Some(ir),
                stderr: String::new(),
            })
        }
        EmitMode::Object => {
            let object = out.unwrap_or_else(|| PathBuf::from(format!("{stem}.o")));
            let options = CompileOptions {
                opt,
                triple: Some(host_triple()),
                kind: EmitKind::Object,
                debug_info,
                pgo_generate: pgo_generate.clone(),
                pgo_profile: pgo_profile.clone(),
            };
            compile_to_file(&program, &graph.source_map, &options, &object)
                .map_err(internal_error)?;
            Ok(Outcome {
                exit_code: 0,
                stdout: None,
                stderr: format!("wrote {}\n", object.display()),
            })
        }
        EmitMode::Binary => {
            let exe = out.unwrap_or_else(|| {
                PathBuf::from(if cfg!(windows) {
                    format!("{stem}.exe")
                } else {
                    stem.clone()
                })
            });
            let dir = temp_dir("build");
            let object = dir.join("main.o");
            let options = CompileOptions {
                opt,
                triple: Some(host_triple()),
                kind: EmitKind::Object,
                debug_info,
                pgo_generate: pgo_generate.clone(),
                pgo_profile: pgo_profile.clone(),
            };
            compile_to_file(&program, &graph.source_map, &options, &object)
                .map_err(internal_error)?;
            let result = if let Some(kind) = &sanitize {
                link_sanitized(&object, &exe, kind).map_err(internal_error)
            } else {
                // Release binaries ship stripped unless the user asked
                // for debug info: unstripped, the runtime archive's std
                // DWARF inflates every binary by megabytes.
                link::link(&object, &exe, release && !debug_info).map_err(internal_error)
            };
            let _ = std::fs::remove_dir_all(&dir);
            result?;
            Ok(Outcome {
                exit_code: 0,
                stdout: None,
                stderr: format!("built {}\n", exe.display()),
            })
        }
    }
}

fn link_sanitized(object: &Path, out: &Path, kind: &str) -> Result<(), String> {
    if kind != "address" {
        return Err(format!("unknown sanitizer `{kind}` (supported: address)"));
    }
    let clang = crate::doctor::find_on_path("clang").ok_or_else(|| {
        "`--sanitize=address` needs `clang`, which was not found on PATH".to_string()
    })?;
    link::link_with_clang(&clang, object, out, &["-fsanitize=address".to_string()])
}

fn internal_error(message: String) -> Failure {
    Failure::Internal(message)
}

fn exit_code_of(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}
