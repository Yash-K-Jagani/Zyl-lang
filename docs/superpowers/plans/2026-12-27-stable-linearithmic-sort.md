# Stable Linearithmic `Vec` Sort Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace quadratic insertion sort in Zyl's runtime and interpreter with a stable O(n log n) merge sort while keeping Vec::sort/sort_by output and the 1.0 language surface unchanged.

**Architecture:** The native/JIT runtime gets one internal bottom-up stable merge-sort helper shared by `zyl_vec_sort` and `zyl_vec_sort_ctx`; the interpreter mirrors the same bottom-up algorithm over `Value` arrays. No ABI, codegen, sema, MIR, or stdlib changes are needed.

**Tech Stack:** Rust 2024 workspace (`zyl-runtime`, `zyl-interp`, `zyl-driver`), Zyl std fixtures, Cargo tests, LLVM-backed `zyl build --release`.

**Spec:** `docs/superpowers/specs/2026-12-27-stable-linearithmic-sort-design.md`

## Global Constraints

- Zyl 1.0 language surface stays frozen; no syntax or type-system changes.
- `zyl_vec_sort` and `zyl_vec_sort_ctx` ABI signatures stay intact; no codegen or bootstrap-emitter changes in this slice.
- Sort must remain stable: equal elements keep their original relative order.
- Native/JIT use the runtime archive; rebuild `cargo build -p zyl-runtime --features crt-main` before native tests.
- Do not reintroduce quadratic behavior in the interpreter; mirror the same bottom-up merge passes.
- Measure before and after on the same deterministic workload; reject a neutral or regressed result and report the numbers with the slice.

## Review Focus

- `sort_by` context pointer and comparator sign: a non-trivial context (`factor = -1`) and comparator results beyond `-1/0/1` must order correctly; covered by `vec_sort_ctx_forwards_context_and_is_stable`.
- Elements wider than one word (strings or multi-field records) must move byte-exactly, not just scalar `int`s; covered by existing `tests/std/sort.zyl` string sorts and the `Rec` fixture.
- Equal keys spanning merge boundaries must stay stable; covered by runtime stability test, small fixture sequences, all-equal case, and 257-element duplicate-key case.
- Reverse-sorted and already-sorted inputs must not hit an O(n²) comparison path; covered by the runtime comparison-count unit test and the interpreter `comparisons <= 2048` fixture assertion.
- Empty, single-element, and all-equal vectors must not read out of bounds; covered by runtime edge test and fixture edge cases.

---

### Task 1: Runtime stable merge sort

**Files:**
- Modify: `crates/zyl-runtime/src/lib.rs:653` (`zyl_vec_sort`), `:1111` (`zyl_vec_sort_ctx`), `:2231` (`mod tests`)
- Scratch benchmark (not committed): `E:\Temp\opencode\zyl-sort-bench.zyl`

**Interfaces:**
- Consumes: `type MapCmp = unsafe extern "C" fn(*const c_void, *const c_void) -> i32;` and the existing ABI signatures of `zyl_vec_sort` / `zyl_vec_sort_ctx`.
- Produces: internal helper `unsafe fn stable_merge_sort<F>(base: *mut u8, len: usize, elem_size: usize, cmp: F) where F: FnMut(*const c_void, *const c_void) -> i32`; both exported functions remain unchanged and call it.

- [ ] **Step 1: Capture the pre-change native baseline**

Create `E:\Temp\opencode\zyl-sort-bench.zyl` with a deterministic 20,000-element reverse/LCG sort workload that builds two identical `Vec<int>`s, sorts one with `Vec::sort` and the other with `Vec::sort_by(|a: int, b: int| a - b)`, and prints one checksum over both sorted vectors ending in a newline. Build and time it with the current code:

```powershell
cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver --bin zyl
target\release\zyl.exe build --release E:\Temp\opencode\zyl-sort-bench.zyl -o E:\Temp\opencode\zyl-sort-bench-before.exe
hyperfine --warmup 1 --runs 5 E:\Temp\opencode\zyl-sort-bench-before.exe
```

Record the checksum stdout and median time. The baseline must finish above the merge-sort run; do not proceed if the workload is folded away (checksum must depend on every element).

- [ ] **Step 2: Write failing runtime unit tests**

Add to `mod tests` in `crates/zyl-runtime/src/lib.rs`:

```rust
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SortItem {
    key: i64,
    seq: i64,
}

unsafe extern "C" fn sort_item_cmp(a: *const c_void, b: *const c_void) -> i32 {
    let a = unsafe { &*(a as *const SortItem) };
    let b = unsafe { &*(b as *const SortItem) };
    match a.key.cmp(&b.key) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

struct SortCtx {
    factor: i64,
}

unsafe extern "C" fn sort_item_ctx_cmp(
    ctx: *const c_void,
    a: *const c_void,
    b: *const c_void,
) -> i32 {
    let factor = unsafe { (*(ctx as *const SortCtx)).factor };
    let a = unsafe { &*(a as *const SortItem) };
    let b = unsafe { &*(b as *const SortItem) };
    let order = match a.key.cmp(&b.key) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    order * factor as i32
}

static SORT_CMP_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

unsafe extern "C" fn counting_i64_cmp(a: *const c_void, b: *const c_void) -> i32 {
    SORT_CMP_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let a = unsafe { *(a as *const i64) };
    let b = unsafe { *(b as *const i64) };
    match a.cmp(&b) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

#[test]
fn vec_sort_orders_edges_and_stays_stable() {
    let sort_items = |items: &mut Vec<SortItem>| {
        zyl_vec_sort(
            items.as_mut_ptr() as *mut c_void,
            items.len(),
            std::mem::size_of::<SortItem>(),
            sort_item_cmp,
        );
    };
    let mut items = vec![
        SortItem { key: 2, seq: 0 },
        SortItem { key: 1, seq: 1 },
        SortItem { key: 2, seq: 2 },
        SortItem { key: 1, seq: 3 },
        SortItem { key: 2, seq: 4 },
    ];
    sort_items(&mut items);
    assert_eq!(
        items.iter().map(|i| (i.key, i.seq)).collect::<Vec<_>>(),
        vec![(1, 1), (1, 3), (2, 0), (2, 2), (2, 4)]
    );
    let mut empty: Vec<SortItem> = Vec::new();
    sort_items(&mut empty);
    assert!(empty.is_empty());
    let mut one = vec![SortItem { key: 5, seq: 9 }];
    sort_items(&mut one);
    assert_eq!(one, vec![SortItem { key: 5, seq: 9 }]);
    let mut sorted = vec![
        SortItem { key: 1, seq: 0 },
        SortItem { key: 2, seq: 1 },
        SortItem { key: 3, seq: 2 },
    ];
    sort_items(&mut sorted);
    assert_eq!(sorted, vec![
        SortItem { key: 1, seq: 0 },
        SortItem { key: 2, seq: 1 },
        SortItem { key: 3, seq: 2 },
    ]);
    let mut reverse = vec![
        SortItem { key: 3, seq: 0 },
        SortItem { key: 2, seq: 1 },
        SortItem { key: 1, seq: 2 },
    ];
    sort_items(&mut reverse);
    assert_eq!(reverse, vec![
        SortItem { key: 1, seq: 2 },
        SortItem { key: 2, seq: 1 },
        SortItem { key: 3, seq: 0 },
    ]);
}

#[test]
fn vec_sort_ctx_forwards_context_and_is_stable() {
    let mut items = vec![
        SortItem { key: 2, seq: 0 },
        SortItem { key: 1, seq: 1 },
        SortItem { key: 2, seq: 2 },
        SortItem { key: 1, seq: 3 },
        SortItem { key: 2, seq: 4 },
    ];
    let ctx = SortCtx { factor: -1 };
    zyl_vec_sort_ctx(
        items.as_mut_ptr() as *mut c_void,
        items.len(),
        std::mem::size_of::<SortItem>(),
        sort_item_ctx_cmp,
        &ctx as *const SortCtx as *const c_void,
    );
    assert_eq!(
        items.iter().map(|i| (i.key, i.seq)).collect::<Vec<_>>(),
        vec![(2, 0), (2, 2), (2, 4), (1, 1), (1, 3)]
    );
}

#[test]
fn vec_sort_uses_at_most_n_log_n_comparisons() {
    let mut values: Vec<i64> = (0..256).rev().collect();
    SORT_CMP_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);
    zyl_vec_sort(
        values.as_mut_ptr() as *mut c_void,
        values.len(),
        std::mem::size_of::<i64>(),
        counting_i64_cmp,
    );
    assert!(values.windows(2).all(|pair| pair[0] <= pair[1]));
    assert!(
        SORT_CMP_CALLS.load(std::sync::atomic::Ordering::SeqCst) <= 256 * 8,
        "sort must stay O(n log n)"
    );
}
```

- [ ] **Step 3: Run tests to verify the comparison-bound test fails**

Run: `cargo test -p zyl-runtime vec_sort_ -- --nocapture`

Expected: `vec_sort_uses_at_most_n_log_n_comparisons` FAILS on the existing insertion sort (`32640 > 2048`); the two stability tests pass, proving they pin existing behavior.

- [ ] **Step 4: Implement `stable_merge_sort` and route both ABI wrappers through it**

In `crates/zyl-runtime/src/lib.rs`, add one internal `unsafe fn stable_merge_sort<F>(base: *mut u8, len: usize, elem_size: usize, mut cmp: F)`:

- Allocate scratch space for `len * elem_size` bytes rounded up to 16-byte units using `Vec<u128>` (`Vec::with_capacity(words)`), giving a 16-byte-aligned pointer and automatic cleanup on unwind.
- Bottom-up merge passes with `width = 1, 2, 4, ...`; merge `[left, left+width)` and `[left+width, right)`; when the left-run element is `<=` the right-run element, take the left first (stable); copy untouched right runs and leftover elements; swap source/destination buffers; copy the final buffer back to `base` only if it is not already `base`.
- Use `std::ptr::copy_nonoverlapping` with `elem_size` per element and guard all pointer arithmetic; handle `len < 2` as a no-op.
- Make `zyl_vec_sort` call `stable_merge_sort(ptr as *mut u8, len, elem_size, |a, b| cmp(a, b))` after its existing null/len/elem-size guard.
- Make `zyl_vec_sort_ctx` call `stable_merge_sort(ptr as *mut u8, len, elem_size, |a, b| cmp(ctx, a, b))` after the same guard.

- [ ] **Step 5: Run runtime tests and verify pass**

Run: `cargo test -p zyl-runtime vec_sort_ -- --nocapture`

Expected: all three sort unit tests pass, including `vec_sort_uses_at_most_n_log_n_comparisons`.

Run: `cargo test -p zyl-runtime` and expect the crate test suite green.

- [ ] **Step 6: Rebuild the runtime archive and capture the post-change baseline**

```powershell
cargo build -q -p zyl-runtime --features crt-main
cargo build -q -p zyl-driver --bin zyl
cargo test -p zyl-driver --test std std_agrees_across_engines -- --nocapture
```

Expected: `tests/std/sort.zyl` and existing `higher.zyl` outputs still match. Then rebuild release runtime/driver and rerun the scratch benchmark from Step 1:

```powershell
cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver --bin zyl
target\release\zyl.exe build --release E:\Temp\opencode\zyl-sort-bench.zyl -o E:\Temp\opencode\zyl-sort-bench-after.exe
hyperfine --warmup 1 --runs 5 E:\Temp\opencode\zyl-sort-bench-after.exe
```

Verify stdout is identical to the before run and record the median time for Task 3.

- [ ] **Step 7: Commit**

```bash
git add crates/zyl-runtime/src/lib.rs
git commit -m "perf: use stable merge sort in runtime vec sort"
```

---

### Task 2: Interpreter mirror and cross-engine stable-sort fixture

**Files:**
- Modify: `crates/zyl-interp/src/eval.rs:1797-1870` (`VecSortBy`, `VecSort`)
- Create: `tests/std/sort_stability.zyl`
- Create: `tests/std/sort_stability.out`
- Modify: `crates/zyl-driver/tests/std.rs` (`std_agrees_across_engines`, after `assert_agrees("sort");`)
- Modify: `crates/zyl-driver/tests/cli.rs` (add a three-engine test near the other cross-engine std tests)

**Interfaces:**
- Consumes: runtime behavior from Task 1; interpreter `Value` (`Clone`), `scalar_cmp`, `sign_extend`, and `call_function`.
- Produces: free helper `fn merge_sort_values<F>(elems: &mut Vec<Value>, mut cmp: F) -> Result<(), Panic> where F: FnMut(&Value, &Value) -> Result<i128, Panic>` in `eval.rs`; both interpreter sort branches use it.

- [ ] **Step 1: Add the cross-engine fixture and register it**

Create `tests/std/sort_stability.zyl`:

```zyl
// Stable Vec::sort / Vec::sort_by and linearithmic comparison work.

struct Rec {
    key: int,
    seq: int,
}

impl Ord for Rec {
    fn cmp(&self, other: &Rec) -> int {
        self.key - other.key
    }
}

impl Eq for Rec {
    fn eq(&self, other: &Rec) -> bool {
        self.key == other.key
    }
}

fn push(v: &mut Vec<Rec>, key: int, seq: int) -> () {
    v.push(Rec { key: key, seq: seq });
}

fn print_seq(v: &Vec<Rec>) -> () {
    let mut i = 0;
    while i < v.len() {
        if i > 0 {
            print(" ");
        }
        print(v[i].seq);
        i += 1;
    }
    print("\n");
}

fn sorted_stable(v: &Vec<Rec>) -> bool {
    let mut i = 1;
    while i < v.len() {
        if v[i - 1].key > v[i].key {
            return false;
        }
        if v[i - 1].key == v[i].key && v[i - 1].seq > v[i].seq {
            return false;
        }
        i += 1;
    }
    return true;
}

fn main() -> () {
    let mut a: Vec<Rec> = Vec::new();
    push(&mut a, 2, 0);
    push(&mut a, 1, 1);
    push(&mut a, 2, 2);
    push(&mut a, 1, 3);
    push(&mut a, 2, 4);
    a.sort();
    print_seq(&a);
    print(sorted_stable(&a));
    print("\n");

    let mut b: Vec<Rec> = Vec::new();
    push(&mut b, 3, 10);
    push(&mut b, 1, 11);
    push(&mut b, 2, 12);
    push(&mut b, 1, 13);
    push(&mut b, 3, 14);
    push(&mut b, 2, 15);
    b.sort_by(|x: Rec, y: Rec| x.key - y.key);
    print_seq(&b);
    print(sorted_stable(&b));
    print("\n");

    let mut empty: Vec<Rec> = Vec::new();
    empty.sort();
    print(sorted_stable(&empty));
    print(" ");

    let mut single: Vec<Rec> = Vec::new();
    push(&mut single, 7, 77);
    single.sort_by(|x: Rec, y: Rec| x.key - y.key);
    print(sorted_stable(&single));
    print(" ");

    let mut rev: Vec<Rec> = Vec::new();
    let mut r = 9;
    while r > 0 {
        push(&mut rev, r, 100 - r);
        r -= 1;
    }
    rev.sort();
    print(sorted_stable(&rev));
    print("\n");

    let mut same: Vec<Rec> = Vec::new();
    let mut s = 0;
    while s < 8 {
        push(&mut same, 5, s);
        s += 1;
    }
    same.sort_by(|x: Rec, y: Rec| x.key - y.key);
    print_seq(&same);
    print(sorted_stable(&same));
    print("\n");

    let mut medium: Vec<Rec> = Vec::new();
    let mut state: int = 999;
    let mut i = 0;
    while i < 257 {
        state = (state * 1103515245 + 12345) % 2147483648;
        let key = (state / 65536) % 17;
        push(&mut medium, key, i);
        i += 1;
    }
    medium.sort();
    print(sorted_stable(&medium));
    print(" ");
    print(medium.len());
    print("\n");

    let mut counted: Vec<Rec> = Vec::new();
    let mut k = 256;
    while k > 0 {
        push(&mut counted, k, 300 - k);
        k -= 1;
    }
    let mut comparisons = 0;
    counted.sort_by(|x: Rec, y: Rec| {
        comparisons = comparisons + 1;
        x.key - y.key
    });
    print(sorted_stable(&counted));
    print(" ");
    print(comparisons <= 2048);
    print("\n");
}
```

Create `tests/std/sort_stability.out`:

```text
1 3 0 2 4
true
11 13 12 15 10 14
true
true true true
0 1 2 3 4 5 6 7
true
true 257
true true
```

Add `assert_agrees("sort_stability");` immediately after `assert_agrees("sort");` in `crates/zyl-driver/tests/std.rs`.

Add this test to `crates/zyl-driver/tests/cli.rs`:

```rust
#[test]
fn sort_stability_agrees_across_engines() {
    let program = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/std/sort_stability.zyl");
    let expected = std::fs::read(program.with_extension("out")).unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .args([
                "run",
                &format!("--engine={engine}"),
                program.to_str().unwrap(),
            ])
            .output()
            .expect("run sort stability program");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(output.stdout, expected, "{engine} stdout");
    }
}
```

- [ ] **Step 2: Run the fixture to verify the old interpreter fails**

Run: `cargo test -p zyl-driver --test std std_agrees_across_engines -- --nocapture`

Expected: FAIL on `sort_stability` interpreter output: the old interpreter uses insertion sort for the 256-element reverse `sort_by`, so it prints `true false` for the last line instead of `true true` (comparison count exceeds 2048).

- [ ] **Step 3: Implement the shared interpreter merge helper**

Add near `scalar_cmp` in `crates/zyl-interp/src/eval.rs`:

```rust
fn merge_sort_values<F>(
    elems: &mut Vec<Value>,
    mut cmp: F,
) -> Result<(), Panic>
where
    F: FnMut(&Value, &Value) -> Result<i128, Panic>,
```

Implement the same bottom-up stable merge passes as the runtime: `width = 1, 2, 4, ...`; merge adjacent runs; take left when `cmp(left, right)? <= 0`; use a second `Vec<Value>` (`vec![Value::Unit; len]`) as the destination with `clone()` per element; swap source/destination per pass; assign the final source back to `*elems`; return early for `len < 2`.

Rewrite the two branches:

- `Rvalue::VecSortBy`: keep the existing `obj`/`func_id` extraction, build a closure `|a: &Value, b: &Value| -> Result<i128, Panic>` that wraps `a`/`b` in `Value::Ref(Rc::new(RefCell::new(...)))` exactly as before, calls `self.call_function(func_id, args, span)?`, and maps `Value::Int(bits)` through `sign_extend(bits, 64)` (other values -> `0`); call `merge_sort_values(&mut elems, &mut elem_cmp)?`; store the sorted vector back through `*data.borrow_mut() = elems`.
- `Rvalue::VecSort`: same shape; when `cmp_fn` is `Some(slot)`, call that slot with the wrapped refs; when `None`, return `Ok(scalar_cmp(a, b))`.

Do not keep any insertion-sort loop in either branch.

- [ ] **Step 4: Run std, CLI, and comparison regressions**

Run:

```powershell
cargo build -q -p zyl-runtime --features crt-main
cargo test -q -p zyl-driver --test std
cargo test -q -p zyl-driver --test cli sort_stability_agrees_across_engines
cargo test -q -p zyl-driver --test examples -- --nocapture
```

Expected: all pass; `sort.zyl`, `higher.zyl`, `sort_stability.zyl`, comparison stdout/exit codes all unchanged and engine-agreeing.

- [ ] **Step 5: Commit**

```bash
git add crates/zyl-interp/src/eval.rs tests/std/sort_stability.zyl tests/std/sort_stability.out crates/zyl-driver/tests/std.rs crates/zyl-driver/tests/cli.rs
git commit -m "perf: mirror stable merge sort in interpreter"
```

---

### Task 3: Final verification and recorded slice results

**Files:**
- Modify: `eval/RESULTS.md` (add a short runtime-slice measurement section)
- Modify: `docs/superpowers/specs/2026-12-27-stable-linearithmic-sort-design.md` (`Status: implemented`)

**Interfaces:**
- Consumes: baseline and post-change scratch benchmark timings from Task 1; fixture/gates from Task 2.
- Produces: recorded before/after numbers and green verification evidence for this slice.

- [ ] **Step 1: Run the complete relevant gate set**

```powershell
cargo test -q -p zyl-runtime
cargo build -q -p zyl-runtime --features crt-main
cargo test -q -p zyl-driver --test std
cargo test -q -p zyl-driver --test cli sort_stability_agrees_across_engines
cargo test -q -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0
scripts\eval.ps1 --compare
```

Expected: every command exits 0; comparison suite parity holds; MIR parity stays unchanged. If a gate fails, fix or report the failure rather than claiming success.

- [ ] **Step 2: Record the measured slice**

Add a section to `eval/RESULTS.md` with:
- date and host (`Windows x86-64`, same host as the recorded evaluation),
- workload description (20,000-element deterministic `Vec<int>` reverse/LCG sort, identical stdout checksum),
- before median / after median in ms and speedup from the Task 1 scratch runs,
- the note that comparison-suite programs and cross-engine fixtures remained byte-identical.

Set the design doc status to `Status: implemented`.

- [ ] **Step 3: Commit**

```bash
git add eval/RESULTS.md docs/superpowers/specs/2026-12-27-stable-linearithmic-sort-design.md
git commit -m "docs: record stable sort slice results"
```
