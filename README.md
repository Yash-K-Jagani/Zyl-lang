# Zyl

Zyl is a statically typed, native, general-purpose programming language for humans and machines that write code together.

Its thesis: the only trust mechanism that scales to machine-written code is machine-checked guarantee. Zyl spends its complexity budget on verification depth rather than syntax sugar.

- **Strict types** — no implicit conversion, no `null`, no exceptions, no overloading, exhaustive matching.
- **Three memory tiers** — owned/borrowed, arena, `unsafe`. Rust-style ownership, no lifetime annotations in source.
- **Diagnostics as a product** — stable codes, a span, a cause, and the smallest edit that fixes it.
- **Fast like Rust, quick like Yashy** — LLVM `-O3` with LTO and PGO for runtime, query-based incremental checking for sub-100 ms feedback. Benchmarked against Rust and C on every phase gate.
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

**Design v1.0, approved for implementation.** Phases 1–2 are implemented and gate-green on Windows and Linux; Phase 3 (semantics) is implemented: the Rust workspace, the diagnostic spine, `zyl doctor`, a real `zyl check` (module graph, name resolution, bidirectional type checking, exhaustiveness, one-diagnostic-per-cause corpus), `zyl fmt`, a lossless lexer/parser for the whole grammar with error recovery, the twenty-program round-trip corpus, and in-process LLVM linking. Execution (Phase 4) is next. 1.0 is the first stable milestone, not the end of the language.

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

## Documents

| Document | Contents |
|---|---|
| [docs/DESIGN.md](docs/DESIGN.md) | The language: strictness rules, grammar, memory model, contracts, diagnostics |
| [docs/DIAGNOSTICS.md](docs/DIAGNOSTICS.md) | The diagnostic contract: human form, JSON schema, codes, exit codes |
| [docs/GRAMMAR.md](docs/GRAMMAR.md) | The reference grammar the parser implements |
| [docs/plans/README.md](docs/plans/README.md) | How the plans work |
| [docs/plans/2026-12-09-zyl-1.0-master-plan.md](docs/plans/2026-12-09-zyl-1.0-master-plan.md) | Phase spine, global constraints, gate protocol |
| `docs/plans/2026-12-09-phase-*.md` | One file per phase, each with its own gate |

## License

MIT — see [LICENSE](LICENSE).
