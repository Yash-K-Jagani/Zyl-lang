# Zyl examples

- [`hello.zyl`](hello.zyl) — the smallest complete program.
- [`zjson/`](zjson) — a real multi-file project: a JSON formatter, minifier,
  validator, and path query CLI built only on the standard library.

## `zjson`

`zjson` uses a local package manifest, two local modules (`format` and
`query`), `std::json`, `std::io`, `std::env`, and `std::process`. It is the
real-program regression anchor for the compiler and standard library; the
`zjson_example_formats_queries_validates_and_rewrites` test in
`crates/zyl-driver/tests/cli.rs` exercises every command, error path, and the
project build.

```console
$ cd examples/zjson
$ zyl check src/main.zyl
$ zyl run src/main.zyl -- validate sample.json
$ zyl run src/main.zyl -- format sample.json
$ zyl run src/main.zyl -- minify sample.json
$ zyl run src/main.zyl -- get owner.name sample.json
$ zyl run src/main.zyl -- get 'items[1].id' sample.json
$ zyl run src/main.zyl -- format --write sample.json
$ zyl build --offline src/main.zyl
```

Commands and exit codes:

| Command | Output | Exit |
|---|---|---|
| `format [--write] <file>` | pretty JSON on stdout, or rewrites `<file>` | `0`, `1` invalid JSON, `2` I/O/usage |
| `minify <file>` | compact JSON on stdout | same |
| `validate <file>` | nothing on stdout when valid | same |
| `get <path> <file>` | compact JSON value at `path` (e.g. `owner.name`, `items[1].id`) | `1` when the path is absent |

Because it uses `std::io` and `std::process`, run and test it on the `native`
or `jit` engine; the interpreter intentionally refuses those extern modules.

The project is also the first entry in the evaluation anchor described in
[`eval/README.md`](../eval/README.md).

## Language comparison suite

[`compare/`](compare) contains small, deterministic CLI programs implemented
three times — in Zyl, Python, and Rust — with the same command-line contract
and byte-identical stdout/exit codes. Each directory has a shared `cases.txt`
(one argument per line, passed together) and `expected.txt`.

- [`compare/zcalc/`](compare/zcalc) — recursive-descent integer expression
  evaluator: `zcalc "1 + 2 * 3" ...`. Exercises structs, methods, `Result`,
  char/string parsing, recursion, and error exits.
- [`compare/zlog/`](compare/zlog) — access-log summarizer:
  `zlog sample.log`. Exercises file I/O, string splitting/trimming/parsing,
  `Vec`, structs, closures, and custom sorting.

[`zlisp/`](zlisp) is a fourth comparison project and the largest of the real
programs so far: a Lisp interpreter (`zlisp <program>`) with a lexer/parser,
quoted data, lexical closures, `define`/`lambda`/`let`/`begin`/`if`, an
environment of frames, and integer/list builtins. It uses named-field enum
variants such as `Value::Closure { params, body, env }` to model runtime
values, and its `sample.lisp`, `parse-error.lisp`, `unbound.lisp`, and
`div-zero.lisp` fixtures cover the success and error paths.

Run the equality checks and print the comparison metrics:

```console
$ cargo test -p zyl-driver --test examples -- --nocapture
$ ./scripts/eval.ps1 --compare
```

The test also checks matching error behavior (usage, invalid expression,
division by zero, missing file, parse error, unbound symbol) across the
implementations. Python and Rust runs are skipped with a note if those
toolchains are not installed; the Zyl implementation is always checked.

`zlisp` lives directly under [`zlisp/`](zlisp) rather than `compare/`; the
same test discovers it, runs its fixtures, and records its metrics alongside
`zcalc` and `zlog`.
