# Benchmarks

The runtime budget in the master plan is measured on twelve programs, each
written three times from the same algorithm: Zyl, Rust and C. The harness, the
`hyperfine` invocation and the regression gate land in Phase 4 with the first
working backend; the list lives in `crates/zyl-bench` so it is visible now.

```
bench/
  zyl/     one .zyl program per name
  rust/    the Rust twin, `-C opt-level=3`
  c/       the C twin, `clang -O3`
  results/ ignored; one JSON per (os, commit)
```

Rules:

- Same algorithm, same input, same output. A checksum is asserted: a wrong
  answer is not a fast answer.
- `hyperfine`, 10 runs, median, pinned cores, both operating systems.
- Checked arithmetic stays on. A program that needs `unchecked { }` publishes
  both rows.
- A 5% regression against the checked-in baseline fails CI.
