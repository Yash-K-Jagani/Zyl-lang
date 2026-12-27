# The Zyl Book

A short tour. Every program below is a tested file under
`tests/book/` — `conformance::book_examples_agree_across_engines`
runs each on both engines and compares against its `.out` file, so
the examples cannot drift from the compiler. The closing `zjson`
tour is the real project in [`examples/zjson/`](../examples/zjson);
`zjson_example_formats_queries_validates_and_rewrites` in the CLI
tests keeps its commands and output honest.

## Getting started

Install a release archive with `scripts/install.ps1` or `scripts/install.sh`
(see the README), or build from source with `cargo build -p zyl-driver`.
Then create and run a project:

```console
$ zyl new hello
$ cd hello
$ zyl run                     # hello, zyl
$ zyl run --engine=interp     # hello, zyl
$ zyl build --offline         # builds main
```

Inside a project, `zyl run` and `zyl build` default to `src/main.zyl`.
The release archive bundles LLVM-C, `rust-lld`, the runtime archive, and the
windows-gnu CRT, so it does not need a separate LLVM, clang, or C toolchain.

## Hello

`tests/book/hello.zyl`:

```zyl
fn main() -> () {
    print("hello, zyl");
}
```

Signatures are explicit, including the `()` return. `print` writes
without a newline, so output composes.

## Collections and closures

`tests/book/collections.zyl` builds a `Vec<string>`, sorts it in
place (`sort` needs `T: Ord`), iterates a borrowed slice, and folds
with a closure capturing nothing but its parameters. Closures are
lambda-lifted: captures become fields of a heap object, and
higher-order `Vec` methods (`map`, `filter`, `fold`, `sort_by`)
take them directly.

## Concurrency

`tests/book/concurrency.zyl` spawns four threads into a nursery —
structured concurrency is the only spawn form, so no thread is ever
detached. Each child increments a shared `AtomicInt` with an
explicit `Ordering`; `join_all` returns results in spawn order,
which is what makes the output deterministic. Captures that are
not `Send` (such as `Rc<T>`) are rejected at compile time with
`E4011`.

## A real program: zjson

[`examples/zjson/`](../examples/zjson) is a small JSON command-line
tool split across `src/main.zyl`, `src/format.zyl`, and
`src/query.zyl`. It has a `zyl.toml` manifest and uses
`std::json`, `std::io`, `std::env`, and `std::process`:

```console
$ cd examples/zjson
$ zyl check src/main.zyl
$ zyl run src/main.zyl -- format sample.json
$ zyl run src/main.zyl -- get owner.name sample.json
"Yash"
$ zyl build --offline src/main.zyl
```

`format --write` rewrites in place, `minify` prints compact JSON, and
`validate` exits silently on success. Invalid JSON exits `1` with the
standard-library parse code, missing files and usage errors exit `2`,
and a missing `get` path exits `1`. The project is run natively because
file and process externs are outside the interpreter.

## Comparing with other languages

[`examples/compare/`](../examples/compare) keeps the same small CLI programs
in Zyl, Python, and Rust. `zcalc` evaluates integer expressions with a
recursive-descent parser, `zlog` summarizes an access log with file I/O,
splitting, parsing, and sorting, `zcsv` validates and aggregates a sales CSV,
`zmandel` renders a fixed-point ASCII Mandelbrot set, `zmd` converts a small
Markdown subset to HTML, `zword` reports the top words in a text file using a
`Map`, `ztree` prints a sorted recursive directory inventory, and `zlisp`
(under [`examples/zlisp/`](../examples/zlisp)) is a small Lisp interpreter with
closures, quoted lists, and named-field enum variants for runtime values.
`cargo test -p zyl-driver --test examples` runs every implementation against
the shared `cases.txt` and `expected.txt` files and checks that stdout, exit
codes, and error messages agree; with `-- --nocapture` it also prints the
size/build/run metrics recorded in [`eval/RESULTS.md`](../eval/RESULTS.md).
