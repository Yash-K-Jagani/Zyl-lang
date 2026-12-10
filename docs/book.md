# The Zyl Book

A short tour. Every program below is a tested file under
`tests/book/` — `conformance::book_examples_agree_across_engines`
runs each on both engines and compares against its `.out` file, so
the examples cannot drift from the compiler.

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
