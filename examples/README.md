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
