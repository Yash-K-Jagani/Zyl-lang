# Zyl

Zyl is a statically typed, native, general-purpose programming language for humans and machines that write code together.

Its thesis: the only trust mechanism that scales to machine-written code is machine-checked guarantee. Zyl spends its complexity budget on verification depth rather than syntax sugar.

- **Strict types** — no implicit conversion, no `null`, no exceptions, no overloading, exhaustive matching.
- **Three memory tiers** — owned/borrowed, arena, `unsafe`. Rust-style ownership, no lifetime annotations in source.
- **Diagnostics as a product** — stable codes, a span, a cause, and the smallest edit that fixes it.
- **Fast like Rust, quick like Yashy** — LLVM `-O3` with LTO and PGO for runtime, and body-level incremental checking that skips unchanged functions (0.43 s warm on a 56k-line workspace in release; the feedback budget is re-scoped with measurements in DESIGN §13). Benchmarked against Rust and C on every phase gate.
- **LLVM native** — in-process C API, JIT for `zyl run`, `rust-lld` for binaries. `clang` is used when present, never required; the user installs nothing but Zyl.
- **No AI in the compiler** — AI-friendliness comes from removing ambiguity.

```zyl
enum Shape {
    Circle(radius: float),
    Rect { w: float, h: float },
    Empty,
}

fn area(s: Shape) -> float {
    match s {
        Shape::Circle(r) => 3.14159 * r * r,
        Shape::Rect { w, h } => w * h,
        Shape::Empty => 0.0,
    }
}

fn main() -> () {
    print(area(Shape::Circle(1.0)));
}
```

## Status

**v1.0.0.** All thirteen phases are implemented and gate-green on Windows: the compiler (lexer, lossless parser, module graph, type checker, borrow checker, MIR, in-process LLVM codegen, interpreter), the standard library, packages (`zyl.toml`, `zyl.lock`, local and hosted signed registries), contracts and assurance levels, diagnostics with a byte-exact corpus, the formatter, LSP and query tooling, and signed release archives. `zyl run` and `zyl build` work without `clang`; `ZYL_LINKER=gnu-lld` links Windows binaries from the Rust toolchain's own CRT with no gcc. 1.0 is the first stable milestone, not the end of the language.

```console
$ cargo build -p zyl-driver
$ ./target/debug/zyl doctor
$ ./target/debug/zyl check tests/check/bad/mixed_arith.zyl
error[E2002]: cannot apply `+` to `int` and `float`
  --> tests/check/bad/mixed_arith.zyl:3:15
  |
3 |     let x = a + b;
  |               ^ both operands must have the same type
  |
  = help: convert one side explicitly (numeric conversion)
  = fix: insert ` as float` after `a` at 3:12
$ echo $?
1
```

## Quickstart

Install a release archive with `scripts/install.ps1` (Windows) or
`scripts/install.sh` (Linux), then put its `bin` directory on `PATH`:

```console
$ ./scripts/install.ps1 zyl-1.0.0-x86_64-pc-windows-gnu.zip zyl-dist
$ $env:PATH = "$PWD\zyl-dist\bin;$env:PATH"
$ zyl doctor
$ zyl new hello
$ cd hello
$ zyl run          # hello, zyl
$ zyl run --engine=interp
$ zyl build --offline
$ .\main.exe
```

The archive bundles LLVM-C, `rust-lld`, the runtime archive, and (on
windows-gnu) the MinGW CRT/import libraries, so `check`, `run`, and `build`
work without Rust, LLVM, clang, or a C compiler on `PATH`. Inside a project,
`zyl run` and `zyl build` default to `src/main.zyl`; pass a file to override
it. For signed archives, set `ZYL_TRUSTED_KEY` to the pinned Ed25519 public
key during install.

## Examples

Start with the tour in [docs/book.md](docs/book.md) and
[examples/hello.zyl](examples/hello.zyl). For a complete multi-file project,
[examples/zjson/](examples/zjson) is a JSON formatter, minifier, validator,
and path query CLI:

```console
$ cd examples/zjson
$ zyl run src/main.zyl -- get owner.name sample.json
"Yash"
$ zyl build --offline src/main.zyl
```

See [examples/README.md](examples/README.md) for all commands, including the
Zyl/Python/Rust comparison programs (seven under
[examples/compare/](examples/compare) plus
[examples/zlisp/](examples/zlisp)), [eval/README.md](eval/README.md) for the
reproducible evaluation anchor, and [docs/RESEARCH.md](docs/RESEARCH.md) for
the measured research note and limits.

## Documents

| Document | Contents |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | The language: strictness rules, grammar, memory model, contracts, diagnostics |
| [docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md) | The diagnostic contract: human form, JSON schema, codes, exit codes |
| [docs/GRAMMAR.md](docs/GRAMMAR.md) | The reference grammar the parser implements |
| [docs/RESEARCH.md](docs/RESEARCH.md) | Research note: evidence, language comparison results, findings, and limits |
| [docs/plans/README.md](docs/plans/README.md) | How the plans work |
| [docs/plans/2026-12-09-zyl-1.0-master-plan.md](docs/plans/2026-12-09-zyl-1.0-master-plan.md) | Phase spine, global constraints, gate protocol |
| `docs/plans/2026-12-09-phase-*.md` | One file per phase, each with its own gate |

## License

MIT — see [LICENSE](LICENSE).
