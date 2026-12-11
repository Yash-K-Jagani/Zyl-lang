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

fn load_and_lower(path: &Path) -> Result<(ModuleGraph, Program), Failure> {
    let (graph, _load_diagnostics) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    match lower_graph(&graph) {
        Ok(program) => Ok((graph, program)),
        Err(diagnostics) => Err(Failure::Diagnostics(graph.source_map.clone(), diagnostics)),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "zyl-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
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
    run_path_workers(path, engine, stdin_bytes, 1)
}

/// `run_path` with a deterministic logical worker bound for the interp
/// engine (`--workers`, at least 1). Native/JIT scheduling is the OS's,
/// so callers restrict the flag to interp.
pub fn run_path_workers(
    path: &Path,
    engine: Engine,
    stdin_bytes: Option<&[u8]>,
    workers: usize,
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
            let mut interp = zyl_interp::Interpreter::new(&program, &input).with_workers(workers);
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
                };
                let compiled = compile_to_file(&program, &graph.source_map, &options, &object)
                    .map_err(internal_error);
                let outcome = compiled.and_then(|()| {
                    let bytes = std::fs::read(&object).map_err(|error| {
                        internal_error(format!("cannot read JIT object: {error}"))
                    })?;
                    let symbols = crate::jit_symbols::runtime_symbols();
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
            };
            compile_to_file(&program, &graph.source_map, &options, &object)
                .map_err(internal_error)?;
            link::link(&object, &exe).map_err(internal_error)?;
            let mut command = Command::new(&exe);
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

pub fn build_path(
    path: &Path,
    mode: EmitMode,
    out: Option<PathBuf>,
    release: bool,
    debug_info: bool,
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
            stdout: Some(program.to_text()),
            stderr: String::new(),
        }),
        EmitMode::LlvmIr => {
            let options = CompileOptions {
                opt,
                triple: Some(host_triple()),
                kind: EmitKind::Ir,
                debug_info,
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
            };
            compile_to_file(&program, &graph.source_map, &options, &object)
                .map_err(internal_error)?;
            let result = if let Some(kind) = &sanitize {
                link_sanitized(&object, &exe, kind).map_err(internal_error)
            } else {
                link::link(&object, &exe).map_err(internal_error)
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
