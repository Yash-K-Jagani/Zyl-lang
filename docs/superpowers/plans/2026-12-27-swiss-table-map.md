# Insertion-ordered SwissTable `Map` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the prelude `Map`'s linear raw-entry scan with a Blood-style insertion-ordered SwissTable in the runtime, native/JIT codegen, and interpreter, preserving the Zyl 1.0 surface and observable behavior.

**Architecture:** `Map<K, V>` becomes a nine-field inline header (`keys`, `values`, `len`, `cap`, `ctrl`, `idx`, `hashes`, `slots`, `used`) over dense parallel key/value buffers and a control-byte/index table. Runtime operations own the header and use generated `cmp`/`hash` callbacks; codegen gets a dedicated LLVM layout, hash callback, and drop glue; the interpreter mirrors the same table and ordering rules with a dedicated `Value::Map`.

**Tech Stack:** Rust 2024 workspace (`zyl-runtime`, `zyl-codegen`, `zyl-interp`, `zyl-driver`), LLVM-backed codegen/JIT, Zyl std fixtures, the self-hosted `bootstrap` emitter, Cargo tests, release binaries with `hyperfine`.

**Spec:** `docs/superpowers/specs/2026-12-27-swiss-table-map-design.md`

## Global Constraints

- Zyl 1.0 language surface stays frozen: no new syntax, methods, trait bounds, or type-system features. The prelude surface remains `new`, `insert`, `get`, `contains`, `remove`, `len`, and `is_empty`.
- Do not change sema, MIR, borrow checking, `std::hash`/`std::hash::HashMap`, `Vec`, `ArenaVec`, or `Box`.
- Old linear `zyl_map_*` signatures are replaced, not kept alongside the new ABI. Update runtime, codegen, JIT symbol wiring, and bootstrap in lockstep.
- `zyl-runtime` keeps no external crate dependencies; no global map registry, shared lock, randomized hash, or process-wide seed.
- Native/JIT and interpreter must agree byte-for-byte on stdout, drop output, and failure behavior. Equal keys must hash equally within an engine; hash collisions are resolved with `cmp`.
- Preserve insertion order, overwrite-in-place behavior, shift-remove order, drop order (front-to-back, key then value), and existing overwrite/removal key ownership/drop behavior.
- Any map allocation failure or size overflow aborts the process after validating/allocating all needed storage, before mutating the header or out-parameters.
- Measure the same scratch workloads before and after; reject a neutral/regressed result and report checksums plus median-of-five timings in `eval/RESULTS.md`.

## Review Focus

- Keys whose equality and hash must agree across separately built values: runtime-built `string` keys, `&str` views, and `float`/`f32` signed zero (`-0.0 == 0.0`), plus deliberate hash collisions. Covered by the runtime collision test, interpreter hash test, `map_swiss` fixture, and existing `map.zyl`/CLI map test.
- Middle removal must shift dense entries, preserve order, decrement every affected occupied slot index, leave `used` unchanged, and make reinsertion append at the end. Covered by runtime `map_middle_remove_shifts_order_and_slot_indices`, interpreter map unit test, fixture ordering/drop checks, and `determinism.zyl`.
- Growth and tombstone churn must trigger entry/table growth and same-size rehashing without calling the key hasher again for cached entries; the table must keep working across repeated churn. Covered by runtime growth/churn tests with a call-counting hasher, interpreter churn test, and the growth/churn fixture.
- Overwrite/removal ownership and out-parameters: overwrite updates only the value, writes old value/replaced flag, and leaves key position/hash unchanged; misses leave `out_old` untouched; remove returns the old value without invoking `Drop` for the removed stored key or by-value probe key. Covered by runtime roundtrip/represented-flag assertions, existing `vec_drop`/`map`/`determinism` fixtures, and the new drop fixture.
- Zero-sized key/value strides, empty-map operations, and free/zeroing must never dereference null or zero-size data. Covered by runtime `map_empty_zero_strides_and_free`, existing `vec_drop.zyl` (`Map<int, S>`), and code paths that allocate/validate before committing header/out-param writes.
- Allocation failure or checked-size overflow must abort before mutating the header or any out-parameter. Covered by runtime `map_growth_overflow_leaves_header_and_out_params_unchanged` through the internal fallible insert helper; every growth path allocates and validates all new storage before committing.

---

### Task 1: Deterministic hash helpers and pre-change baselines

**Files:**
- Modify: `crates/zyl-runtime/src/lib.rs` (add hash helpers near `zyl_bytes_eq`/`type MapCmp`; add tests in `mod tests` ~:2295)
- Scratch only (not committed): `E:\Temp\opencode\zyl-map-bench-int.zyl`, `E:\Temp\opencode\zyl-map-bench-string.zyl`, `E:\Temp\opencode\zyl-map-baseline.txt`

**Interfaces:**
- Produces:
  - `#[unsafe(no_mangle)] pub extern "C" fn zyl_map_hash_bytes(ptr: *const u8, len: usize) -> u64`
  - `#[unsafe(no_mangle)] pub extern "C" fn zyl_map_hash_u64(bits: u64) -> u64`
  - Internal `fn map_hash_finish(x: u64) -> u64`
- Contract: `zyl_map_hash_bytes` starts at FNV-1a 64-bit offset basis `0xcbf29ce484222325`, folds each byte with prime `0x100000001b3`, then applies `map_hash_finish`; null or `len == 0` hashes the empty byte slice without dereferencing. `zyl_map_hash_u64` applies `map_hash_finish` directly to `bits` for scalar keys. `map_hash_finish` is the splitmix64 avalanche: `x ^= x >> 30; x *= 0xbf58476d1ce4e5b9; x ^= x >> 27; x *= 0x94d049bb133111eb; x ^ (x >> 31)` (wrapping multiplies).

- [ ] **Step 1: Capture the pre-change release baselines**

Create the two deterministic scratch workloads. Both fold every read into one checksum (`checksum = (checksum * 131 + value) % 1000000007`), print it followed by `\n`, and depend on all inserts/overwrites/removals/misses so nothing can be folded away. Use these exact programs:

`E:\Temp\opencode\zyl-map-bench-int.zyl`:
```zyl
fn main() -> () {
    let n = 3000;
    let mut m: Map<int, int> = Map::new();
    let mut i = 0;
    while i < n {
        m.insert(i, i * 7 % 997 + 1);
        i += 1;
    }
    i = 0;
    while i < n {
        m.insert(i, i * 13 % 991 + 2);
        i += 1;
    }
    let mut checksum = 0;
    i = 0;
    while i < 2 * n {
        match m.get(i) {
            Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
            Option::None => checksum = (checksum * 131 + 17) % 1000000007,
        }
        i += 1;
    }
    i = 0;
    while i < n {
        if i % 3 == 0 {
            match m.remove(i) {
                Option::Some(v) => checksum = (checksum * 131 + v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 3) % 1000000007,
            }
        } else {
            match m.get(i) {
                Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 29) % 1000000007,
            }
        }
        i += 1;
    }
    i = 0;
    while i < n {
        if i % 3 == 0 {
            m.insert(i, i + 7);
            match m.get(i) {
                Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 31) % 1000000007,
            }
        }
        i += 1;
    }
    i = 0;
    while i < n {
        match m.get(i) {
            Option::Some(v) => checksum = (checksum * 131 + *v * 2 + 1) % 1000000007,
            Option::None => checksum = (checksum * 131 + 41) % 1000000007,
        }
        i += 1;
    }
    while i < n + 50 {
        match m.get(i) {
            Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
            Option::None => checksum = (checksum * 131 + 43) % 1000000007,
        }
        i += 1;
    }
    print(checksum);
    print("\n");
}
```

`E:\Temp\opencode\zyl-map-bench-string.zyl`:
```zyl
fn key_for(i: int) -> string {
    let mut s = "k".to_string();
    s.push_str(i.to_string().as_str());
    s
}

fn main() -> () {
    let n = 1200;
    let mut m: Map<string, int> = Map::new();
    let mut i = 0;
    while i < n {
        m.insert(key_for(i), i * 7 % 997 + 1);
        i += 1;
    }
    i = 0;
    while i < n {
        m.insert(key_for(i), i * 13 % 991 + 2);
        i += 1;
    }
    let mut checksum = 0;
    i = 0;
    while i < 2 * n {
        let k = key_for(i);
        match m.get(k) {
            Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
            Option::None => checksum = (checksum * 131 + 17) % 1000000007,
        }
        i += 1;
    }
    i = 0;
    while i < n {
        if i % 3 == 0 {
            let k = key_for(i);
            match m.remove(k) {
                Option::Some(v) => checksum = (checksum * 131 + v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 3) % 1000000007,
            }
        } else {
            let k = key_for(i);
            match m.get(k) {
                Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 29) % 1000000007,
            }
        }
        i += 1;
    }
    i = 0;
    while i < n {
        if i % 3 == 0 {
            let k = key_for(i);
            m.insert(k, i + 7);
            let probe = key_for(i);
            match m.get(probe) {
                Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
                Option::None => checksum = (checksum * 131 + 31) % 1000000007,
            }
        }
        i += 1;
    }
    i = 0;
    while i < n {
        let k = key_for(i);
        match m.get(k) {
            Option::Some(v) => checksum = (checksum * 131 + *v * 2 + 1) % 1000000007,
            Option::None => checksum = (checksum * 131 + 41) % 1000000007,
        }
        i += 1;
    }
    while i < n + 50 {
        let k = key_for(i);
        match m.get(k) {
            Option::Some(v) => checksum = (checksum * 131 + *v) % 1000000007,
            Option::None => checksum = (checksum * 131 + 43) % 1000000007,
        }
        i += 1;
    }
    print(checksum);
    print("\n");
}
```

Build with the current linear map and run once to record stdout, then run five timed invocations after one warm-up each. Save both checksums and medians in `E:\Temp\opencode\zyl-map-baseline.txt`:

```powershell
cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver --bin zyl
target\release\zyl.exe build --release E:\Temp\opencode\zyl-map-bench-int.zyl -o E:\Temp\opencode\zyl-map-bench-int-before.exe
target\release\zyl.exe build --release E:\Temp\opencode\zyl-map-bench-string.zyl -o E:\Temp\opencode\zyl-map-bench-string-before.exe
E:\Temp\opencode\zyl-map-bench-int-before.exe
E:\Temp\opencode\zyl-map-bench-string-before.exe
hyperfine --warmup 1 --runs 5 --export-json E:\Temp\opencode\zyl-map-int-before.json E:\Temp\opencode\zyl-map-bench-int-before.exe
hyperfine --warmup 1 --runs 5 --export-json E:\Temp\opencode\zyl-map-string-before.json E:\Temp\opencode\zyl-map-bench-string-before.exe
```

Record the median of the five `times` values from each JSON (sorted middle value) in the scratch baseline file. Do not proceed if either program's checksum does not depend on the map results.

- [ ] **Step 2: Write failing runtime hash-helper tests**

Add to `mod tests` in `crates/zyl-runtime/src/lib.rs`:

```rust
#[test]
fn map_hash_helpers_are_deterministic_and_handle_empty() {
    assert_eq!(
        zyl_map_hash_bytes(std::ptr::null(), 0),
        zyl_map_hash_bytes(b"".as_ptr(), 0)
    );
    assert_eq!(
        zyl_map_hash_bytes(b"abc".as_ptr(), 3),
        zyl_map_hash_bytes(b"abc".as_ptr(), 3)
    );
    assert_ne!(
        zyl_map_hash_bytes(b"abc".as_ptr(), 3),
        zyl_map_hash_bytes(b"abd".as_ptr(), 3)
    );
    assert_eq!(zyl_map_hash_u64(42), zyl_map_hash_u64(42));
    assert_ne!(zyl_map_hash_u64(0), zyl_map_hash_u64(1));
}
```

The length-zero assertions pass both a null pointer and an empty slice pointer, so the helper must not dereference `ptr` when `len == 0`.

- [ ] **Step 3: Run the test to verify it fails**

Run: `cargo test -p zyl-runtime map_hash_helpers_are_deterministic_and_handle_empty`

Expected: FAIL to compile because `zyl_map_hash_bytes`/`zyl_map_hash_u64` do not exist.

- [ ] **Step 4: Implement the hash helpers**

Add `map_hash_finish`, `zyl_map_hash_bytes`, and `zyl_map_hash_u64` near `type MapCmp` in `crates/zyl-runtime/src/lib.rs` using the exact constants and rule from Interfaces. Use `wrapping_mul`; return `map_hash_finish(MAP_HASH_FNV_OFFSET)` for null or zero-length bytes. Add `#[allow(clippy::not_unsafe_ptr_arg_deref)]` only if required by the existing lint pattern, with the caller-contract comment.

- [ ] **Step 5: Run the test and commit**

Run: `cargo test -p zyl-runtime map_hash_helpers_are_deterministic_and_handle_empty`

Expected: PASS.

```bash
git add crates/zyl-runtime/src/lib.rs
git commit -m "feat: add deterministic map hash helpers"
```

---

### Task 2: Runtime SwissTable ABI, codegen, and JIT integration

**Files:**
- Modify: `crates/zyl-runtime/src/lib.rs` (replace linear `zyl_map_insert`/`get`/`remove`; add `MapHeader`, `MapHash`, `zyl_map_free`; add runtime map unit tests)
- Modify: `crates/zyl-codegen/src/emit.rs` (`RuntimeFns`, `adt_ty`, Map lowerings, `map_header`, `map_hash`/`map_hashes`, `gen_len`, drop glue, `vec_parts` docs)
- Modify: `crates/zyl-driver/src/jit_symbols.rs` (new map symbols)

**Interfaces:**
- Consumes: Task 1 hash helpers; existing `zyl_alloc`, `zyl_free`, `zyl_bytes_eq`, `MapCmp`.
- Produces:
  ```rust
  #[repr(C)]
  pub struct MapHeader {
      pub keys: *mut c_void,
      pub values: *mut c_void,
      pub len: i64,
      pub cap: i64,
      pub ctrl: *mut u8,
      pub idx: *mut u64,
      pub hashes: *mut u64,
      pub slots: i64,
      pub used: i64,
  }
  pub type MapHash = unsafe extern "C" fn(*const c_void) -> u64;
  ```
  with `MapHeader::empty()` returning zero pointers/counters.
  ```text
  zyl_map_insert(map: *mut MapHeader, key_size: usize, key_align: usize,
                 val_size: usize, val_align: usize, key: *const c_void,
                 value: *const c_void, hash: MapHash, cmp: MapCmp,
                 out_replaced: *mut u8, out_old: *mut c_void)
  zyl_map_get(map: *const MapHeader, key_size: usize, val_size: usize,
              key: *const c_void, hash: MapHash, cmp: MapCmp) -> *const c_void
  zyl_map_remove(map: *mut MapHeader, key_size: usize, val_size: usize,
                 key: *const c_void, hash: MapHash, cmp: MapCmp,
                 out_old: *mut c_void) -> i32
  zyl_map_free(map: *mut MapHeader, key_size: usize, key_align: usize,
               val_size: usize, val_align: usize)
  ```
  `get` takes `key_size` (needed to step the dense key array for comparator confirmation) and `val_size` (needed to return `values + idx * max(val_size, 1)`); the design doc's entry-point line is amended accordingly.
  Internally, factor allocation/growth into a fallible helper:
  ```rust
  #[derive(Debug, PartialEq, Eq)]
  struct MapAllocError;
  unsafe fn map_insert_checked(
      map: *mut MapHeader, key_size: usize, key_align: usize,
      val_size: usize, val_align: usize, key: *const c_void,
      value: *const c_void, hash: MapHash, cmp: MapCmp,
      out_replaced: *mut u8, out_old: *mut c_void,
  ) -> Result<(), MapAllocError>;
  ```
  `zyl_map_insert` delegates to `map_insert_checked` and calls `std::process::abort()` on `Err`; every allocation path returns `Err` on checked-size overflow or null `zyl_alloc` before committing any header field or out-parameter.
  Codegen callback helper:
  ```rust
  fn map_hash(&mut self, state: &mut FnState, key_ty: &MirTy)
      -> Result<(Function, Type), String>
  ```
  returning `u64(ptr) -> i64` (LLVM `i64`) cached in `Codegen.map_hashes` keyed by `key_ty.to_string()`.
  Map header helper:
  ```rust
  fn map_header(&mut self, state: &mut FnState, place: &Place, span: Span)
      -> Result<(MirTy, MirTy, Value), String>
  ```
  returning `(key_ty, val_ty, header_addr)` and following references through `aggregate_addr`.

- [ ] **Step 1: Write failing runtime SwissTable tests**

Add to `mod tests` in `crates/zyl-runtime/src/lib.rs` callbacks and helpers:

```rust
unsafe extern "C" fn map_cmp_i64(a: *const c_void, b: *const c_void) -> i32 {
    i32::from(unsafe { *(a as *const i64) } == unsafe { *(b as *const i64) })
}
unsafe extern "C" fn map_hash_i64(k: *const c_void) -> u64 {
    zyl_map_hash_u64(unsafe { *(k as *const i64) } as u64)
}
unsafe extern "C" fn map_hash_i64_counting(k: *const c_void) -> u64 {
    MAP_HASH_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    map_hash_i64(k)
}
unsafe extern "C" fn map_hash_zero(_: *const c_void) -> u64 { 0 }
unsafe extern "C" fn map_cmp_zero(_: *const c_void, _: *const c_void) -> i32 { 0 }
```

Use `MapHeader::empty()` and call the new ABI directly. Add these tests with assertions:

- `map_scalar_insert_get_overwrite_remove_roundtrip`:
  - insert 10/100, 20/200, 30/300; assert `out_replaced == 0` each and `len == 3`, `cap >= 3`, `slots >= 16`, `used == 3`.
  - get 20 returns a pointer to `200`; get 99 returns null; remove 99 returns 0 and leaves `len`/order unchanged.
  - overwrite 20 with 222: `out_replaced == 1`, `out_old == 200`, len stays 3, get 20 returns 222, keys order remains `[10, 20, 30]`.
  - remove 20: returns 1, old == 222, `len == 2`, get 20 null, get 10/30 still find 100/300.
  - free: header is all null/zero after `zyl_map_free`.
- `map_grows_entries_and_table_across_hundreds_of_keys`:
  - insert keys `0..300` with `i * 10 + 1`; assert every `insert` reports not replaced and final `len == 300`, `cap >= 300`, `slots >= 512` (power-of-two table reached the 75% load threshold across sizes 16→512).
  - every key gets its expected value; miss `-1` and `3000` return null; overwrite key 150 has old value and does not change `len`; free zeroes header.
- `map_tombstone_churn_rehashes_at_same_size_without_rehashing_old_keys`:
  - create map, insert keys `0..12` (12 keys; `len == 12`, `used == 12`, `slots == 16`, at the 75% max load of 12).
  - remove key `5` (`len == 11`, `used == 12`, `slots == 16`, one tombstone).
  - reset `MAP_HASH_CALLS` to 0; insert key `100` using `map_hash_i64_counting`: assert `out_replaced == 0`, the hasher was called **exactly once**, `slots` is still 16, `len == 12`, and `used == 12` (the pre-placement load check saw `used + 1 > 12`, rebuilt the same-size table from the 11 cached hashes with `used = 11`, then placed key 100 in an empty slot without hashing any old key). Verify keys `0..12` except `5` plus `100` all resolve.
  - remove keys `0` and `1` (`len == 10`, `used == 12`, `slots == 16`); keep the remaining ten keys (`2,3,4,6..11,100`) as survivors.
  - run 40 cycles: insert fresh key `200 + cycle` (assert miss/not replaced), assert the inserted key resolves and `len == 11`, then remove that fresh key (assert old value returned and `len == 10`). Assert every cycle keeps `slots == 16`, `used <= 12` (the map's max load), and all survivors resolve; track that at least one cycle's insert reduced `used` relative to before the insert (proving a same-size tombstone rebuild ran), and assert that the churn loop never doubled `slots`.
- `map_middle_remove_shifts_order_and_slot_indices`:
  - insert keys `[10, 20, 30, 40]` values `[100, 200, 300, 400]` with size 8/8.
  - remove 20: `len == 3`; dense keys are `[10, 30, 40]`, values `[100, 300, 400]`, hashes correspond to keys; `used` is unchanged.
  - iterate occupied control bytes (`ctrl[s] & 0x80 == 0`): exactly `len` occupied slots, their `idx[s]` values are a permutation of `0..len`, and every `idx[s] < len`.
  - reinsert 20/2000: append at end, keys `[10, 30, 40, 20]`, len 4; all gets succeed; free zeroes header.
- `map_hash_collisions_still_resolve_by_compare`:
  - use `map_hash_zero` with `map_hash_i64_counting`-style separate insertion; all keys hash 0. Insert 100 distinct keys, overwrite/get/remove half, assert remaining lookups/misses are correct using `map_cmp_i64`; free.
- `map_empty_zero_strides_and_free`:
  - zeroed header: get null, remove 0, free leaves zero header.
  - key_size=0/key_align=1/val_size=0/val_align=1 with always-equal cmp and zero hash: first insert len 1, get returns non-null, second insert replaces (`out_replaced == 1`), remove returns 1 and frees cleanly; free zeroes header.
  - key_size=8/key_align=8/val_size=0/val_align=1 with int keys: insert/get/remove successful, values stride uses 1 byte and free is clean.
- `map_growth_overflow_leaves_header_and_out_params_unchanged`:
  - start with `MapHeader::empty()`, `let mut replaced = 0xAAu8; let mut old: i64 = 0x1122334455667788; let key: i64 = 1; let value: i64 = 2;`
  - call `map_insert_checked(&mut map, usize::MAX, 8, 8, 8, &key as *const i64 as *const c_void, &value as *const i64 as *const c_void, map_hash_i64, map_cmp_i64, &mut replaced, &mut old)`.
  - assert the result is `Err(MapAllocError)`, the entire header is still zero/null (`len == 0`, `cap == 0`, `slots == 0`, all pointers null), `replaced == 0xAA`, and `old == 0x1122334455667788` (no partial mutation/out-param write).

- [ ] **Step 2: Run tests to verify the new API is missing**

Run: `cargo test -p zyl-runtime map_`

Expected: FAIL to compile because `MapHeader`, `zyl_map_free`, and the new signatures do not exist.

- [ ] **Step 3: Implement the runtime SwissTable**

Replace the three linear `zyl_map_*` functions in `crates/zyl-runtime/src/lib.rs` with the new ABI above. Implement these exact invariants:

- `stride(size) = size.max(1)`; alignments clamp with `.max(1)`.
- Empty map header is all null/zero. `insert`/`get`/`remove` on a null header or zero-slot map behave as empty (get null, remove 0, insert initializes storage).
- Slots: `0` when empty, otherwise power-of-two `>= 16`; control bytes length `slots`; `0x80` empty, `0xFE` deleted, `0x00..=0x7F` occupied `h2 = (hash >> 57) as u8`; `groups = slots / 16`; max load `slots - slots / 4` (75%). `idx` is `u64` per slot mapping to dense entry index.
- Probing starts at group `(hash as usize) & (groups - 1)`, scans all 16 lanes, then advances by triangular offsets (`step = 1, 2, ...`, group index wrapped with `& (groups - 1)`). Lookup checks only lanes with the matching `h2`, reads `idx[slot]`, and confirms with `cmp(keys + idx * key_stride, key) == 1`; an empty control byte ends a failed lookup; deleted lanes are skipped. Insertion remembers the first deleted lane and uses it before an empty lane; if no empty lane is found before all groups, abort (corrupt/full table invariant violation).
- Dense entry capacity is independent of `slots`: `cap` starts 0 and doubles to at least 8 when `len == cap`; growth allocates new key/value/hash buffers (`new_cap * key_stride` with align `key_align.max(1)`, `new_cap * val_stride` with align `val_align.max(1)`, `new_cap * 8` with align 8), copies live bytes, then frees old buffers with their exact old sizes/alignments. Apply zero-size copy guard: only call `ptr::copy`/`ptr::copy_nonoverlapping` when the copied byte count `> 0`, so null buffers/zero-size types are never passed to a copy with zero length.
- Table placement rule (exact order):
  1. `insert` computes `hash(key)` exactly once, then probes the existing table (if `slots != 0`) for an existing key: a hit copies old value to `out_old`, copies the new value into the same dense value slot, writes `out_replaced = 1`, leaves key/hash/order/slots/`used`/`len` untouched, and returns without any allocation.
  2. On a miss, compute new entry capacity (`cap == 0` → 8, then double while `< len + 1`) and the required table size: `new_slots = slots`; if `new_slots == 0`, `new_slots = 16`; while `max_load(new_slots) < len + 1`, `new_slots *= 2`. If the table must be allocated/rebuilt because `new_slots != slots`, or because `new_slots == slots && used + 1 > max_load(slots)` (tombstone pressure; note `used > len` is then guaranteed because `max_load >= len + 1`), allocate fresh `ctrl` (`new_slots` bytes, align 1) and `idx` (`new_slots * 8` bytes, align 8), initialize every control byte to `0x80`, and re-place indices in dense entry order from cached `hashes[i]` (call neither the key hasher nor comparator); after rebuild `used = len`. Allocate/validate all required entry-growth and table-rebuild storage **before** mutating any header field or out-parameter; if a required allocation overflows or returns null, free any temporary buffers already allocated for this operation, return `Err(MapAllocError)` from `map_insert_checked` (the exported wrapper aborts), and leave the header/out-params untouched. Commit new pointers/sizes, free replaced old buffers with their exact old sizes/alignments, and set `slots = new_slots`/`used = len` when rebuilt.
  3. Probe the ready table once from the home group, scanning lanes: stop at the first empty lane or a matching occupied key (confirm with `cmp`; if a match appears, take the overwrite path instead of placing). Track the first deleted lane seen while probing. Choose the first deleted lane if one was seen before the terminating empty lane, otherwise the empty lane. Insertion scans all groups and aborts only on a corrupt/full table invariant violation.
  4. Append the dense key/value/hash at `len` (copy with zero-size guard), write the chosen slot's control byte to `h2` and `idx[slot] = len`, increment `used` only when the chosen slot was empty (reusing a deleted lane leaves `used` unchanged), increment `len`, write `out_replaced = 0`, and do not touch `out_old`.
- On remove: compute `hash(key)` once, probe; miss returns 0 without touching header/out_old. Hit copies the removed value to `out_old`, shifts later keys/values/hashes down with `ptr::copy` over element/record sizes (memmove; no drops; guard zero-length copies), decrements every occupied slot's `idx[s]` greater than the removed entry index, sets the removed slot's control byte to `0xFE`, decrements `len` (not `used`), and returns 1.
- `get` is read-only, computes `hash(key)` once, probes using `keys + idx * key_stride` for comparator confirmation, and returns `values + idx * val_stride` or null. Both `key_size` and `val_size` are part of the ABI.
- `free` frees key/value/hash buffers with exact `cap * stride` sizes/alignments (`key_align.max(1)`/`val_align.max(1)`) and `cap * 8` (align 8), frees `ctrl` (`slots`, align 1) and `idx` (`slots * 8`, align 8), then zeroes the header. Null header is a no-op.
- Allocation/size validation: use checked multiplication for every allocation size; compute all required new buffers for an operation before assigning any header field or out-param; if `zyl_alloc` returns null or a multiply overflows, abort with `std::process::abort()` (no partial header and no return to codegen). Zero-size elements still allocate `cap * 1` bytes by stride and are copied with zero-length memcpy only when safe/non-null.
- Remove the old linear scan implementation entirely; keep no old map symbols.

- [ ] **Step 4: Run runtime tests**

Run: `cargo test -p zyl-runtime`

Expected: all runtime tests (new map tests plus existing tests) pass.

- [ ] **Step 5: Update codegen declarations and Map LLVM layout**

In `crates/zyl-codegen/src/emit.rs`:

1. Add `map_free`, `map_hash_bytes`, `map_hash_u64` to `RuntimeFns` and initialize them in `new`:
   - `map_insert`: void, `[ptr, i64, i64, i64, i64, ptr, ptr, ptr, ptr, ptr, ptr]`
   - `map_get`: ptr, `[ptr, i64, i64, ptr, ptr, ptr]` (map, key_size, val_size, key, hash, cmp)
   - `map_remove`: i32, `[ptr, i64, i64, ptr, ptr, ptr, ptr]`
   - `map_free`: void, `[ptr, i64, i64, i64, i64]`
   - `map_hash_bytes`: i64, `[ptr, i64]`
   - `map_hash_u64`: i64, `[i64]`
2. Add `map_hashes: HashMap<String, (Function, Type)>` to `Codegen`, initialized next to `map_cmps`. Do not reuse `map_cmps`: that cache is shared by `map_cmp` (type-text keys) and non-map comparator generation (spawn adapters, polldrop, `ord_cmp`, `sort_by_wrapper` use prefixed keys), so hashes need their own cache and `zylmaphash{ordinal}` ordinals from `map_hashes.len()`.
3. In `adt_ty`, split `Map` from `Vec`: `Map` has nine fields `[ptr, ptr, i64, i64, ptr, ptr, ptr, i64, i64]` in header order. Update the comment; `Vec` stays `[ptr, i64, i64]`.
4. Add `map_hash` beside `map_cmp`, caching in `map_hashes` and naming functions `zylmaphash{ordinal}_{sanitize(key)}`:
   - integral/bool/char: load key, normalize to 64 bits (`zext` narrower widths, `trunc` wider than 64, no-op for 64-bit), call `runtime.map_hash_u64`.
   - `float`/`f32`: load key, compare `OEQ` with `+0.0`, select `+0.0` when equal to canonicalize `-0.0`; bitcast `float` to `i64`, bitcast `f32` to `i32` then `zext` to `i64`; call `map_hash_u64`.
   - `string`/`&str` (after `deref_ref()`): mirror `map_cmp`'s exact reference handling. `map_cmp` checks `matches!(key_ty.deref_ref(), MirTy::Str | MirTy::String)`, then if `matches!(key_ty, MirTy::Ref { .. } | MirTy::RawPtr { .. })` loads the pointer from `params[0]` and loads the fat `{ptr, len}` value from that pointer, otherwise loads the fat value directly from `params[0]`; use the exact same branch, extract field 0 (ptr) and field 1 (len), and call `runtime.map_hash_bytes(ptr, len)` so separately built equal content hashes equally.
   - other keys: call `runtime.map_hash_bytes(params[0], size_of_type(...))` to match the raw-byte comparator fallback (a zero-size key passes length 0).
5. Add `map_header` returning `(key_ty, val_ty, header_addr)` using `aggregate_addr` so `&Map`/`&mut Map` receiver places resolve to the inline header address; reject non-Map types with an error. Keep `vec_parts` for `Vec` only and update its doc comment to say so (Map uses `map_header`).
6. Update `gen_len`: `Vec` extracts field 1; `Map` extracts field 2.

- [ ] **Step 6: Update Map lowering and drop glue**

In `crates/zyl-codegen/src/emit.rs`:

- `MapNew`: build a nine-field aggregate of nulls/zero i64s (`ptr`/`ptr`, `i64`, `i64`, `ptr`×3, `i64`, `i64`).
- `MapInsert`: use `map_header`, compute key/val sizes/alignments from LLVM types, store key/value into entry slots as today (keep `cleanup_remove_local` calls), call `map_insert` with the header address, sizes/alignments, key slot, value slot, `map_hash` callback, `map_cmp` callback, `out_replaced` (i8), and `out_old` (val alloca). Do not store a triple back or compute a new length; branch on `out_replaced` to build `Some(old)` from `out_old` or `None`.
- `MapGet`: use `map_header`; call `map_get(header, key_size, val_size, key_slot, hash_fn, cmp_fn)`; keep null/tag branch constructing `Option<&V>` with `found_ptr` as the `Some` payload pointer directly (no value load), and `None` when null.
- `MapRemove`: use `map_header`; keep key slot/cleanup; call `map_remove(header, key_size, val_size, key_slot, hash_fn, cmp_fn, out_old)`; branch on returned i32 to build `Some(old)` from `out_old` or `None`; no `out_len`/triple store-back.
- Map drop glue: get header address with `addr_of`, load the nine-field aggregate, extract `keys` (field 0), `values` (field 1), `len` (field 2). When key or value needs drop, loop `i` from 0 to `len`: address key at `keys + i * key_stride` and value at `values + i * val_stride` using byte GEP with `stride = size.max(1)`, drop key then value via `gen_drop_elem_at`, increment. Then call `runtime.map_free(header_addr, key_size, key_align, val_size, val_align)` (also for zero-drop maps, so storage is still freed). Remove the old entry-buffer/`vec_free` path.
- Keep `is_drop_local_ty`/`ty_needs_drop_action` container handling for `Map` unchanged; both cleanup and normal drops use this glue.

- [ ] **Step 7: Update JIT symbol wiring**

In `crates/zyl-driver/src/jit_symbols.rs`, register `zyl_map_free` and both hash helpers and keep `zyl_map_insert`/`zyl_map_get`/`zyl_map_remove` pointing at the new runtime functions:

```rust
("zyl_map_free", zyl_runtime::zyl_map_free as *const () as usize),
("zyl_map_get", zyl_runtime::zyl_map_get as *const () as usize),
("zyl_map_hash_bytes", zyl_runtime::zyl_map_hash_bytes as *const () as usize),
("zyl_map_hash_u64", zyl_runtime::zyl_map_hash_u64 as *const () as usize),
("zyl_map_insert", zyl_runtime::zyl_map_insert as *const () as usize),
("zyl_map_remove", zyl_runtime::zyl_map_remove as *const () as usize),
```

- [ ] **Step 8: Build and run native/JIT map tests**

```powershell
cargo build -q -p zyl-runtime --features crt-main
cargo build -q -p zyl-driver --bin zyl
cargo test -q -p zyl-codegen
cargo test -q -p zyl-driver --test std std_agrees_across_engines
cargo test -q -p zyl-driver --test cli map_string_keys_and_mutable_borrows_agree_across_engines
```

Expected: all pass; existing `tests/std/map.zyl`, `determinism.zyl`, and `vec_drop.zyl` remain byte-identical across native/JIT (and interpreter, still on its old implementation until Task 3).

- [ ] **Step 9: Commit**

```bash
git add crates/zyl-runtime/src/lib.rs crates/zyl-codegen/src/emit.rs crates/zyl-driver/src/jit_symbols.rs
git commit -m "perf: use SwissTable layout for runtime map"
```

---

### Task 3: Interpreter SwissTable mirror and cross-engine fixtures

**Files:**
- Create: `crates/zyl-interp/src/map.rs` (`MapData`, hash helpers, table operations, unit tests)
- Modify: `crates/zyl-interp/src/lib.rs` (`pub mod map;`)
- Modify: `crates/zyl-interp/src/value.rs` (`Value::Map`, len, kind, default value, formatting matches)
- Modify: `crates/zyl-interp/src/eval.rs` (Map ops, drop, helper, exhaustive matches)
- Create: `tests/std/map_swiss.zyl`, `tests/std/map_swiss.out`
- Modify: `crates/zyl-driver/tests/std.rs` (add `assert_agrees("map_swiss");` after `map`)
- Modify: `crates/zyl-driver/tests/cli.rs` (add three-engine fixture test)

**Interfaces:**
- Consumes: runtime algorithm/ordering contract from Task 2; existing `Value`, `default_value`, `key_eq` semantics.
- Produces:
  ```rust
  pub struct MapData {
      pub keys: Vec<Value>,
      pub values: Vec<Value>,
      ctrl: Vec<u8>,
      idx: Vec<usize>,
      hashes: Vec<u64>,
      used: usize,
  }
  impl MapData {
      pub fn new() -> Self;
      pub fn len(&self) -> usize;
      pub fn find_index(&self, key: &Value) -> Option<usize>;
      pub fn insert(&mut self, key: Value, value: Value) -> Option<Value>;
      pub fn remove(&mut self, key: &Value) -> Option<Value>;
  }
  ```
  plus `fn map_hash_value(key: &Value) -> u64` inside `map.rs` and `fn map_cell(value: &Value) -> Option<Rc<RefCell<MapData>>>` in `eval.rs` (following one `Value::Ref` layer like `array_entries`).

- [ ] **Step 1: Add failing interpreter map unit tests**

Add `crates/zyl-interp/src/map.rs` with `#[cfg(test)] mod tests` (the module is declared from `lib.rs`) containing:

- `map_hash_canonicalizes_float_zero_and_hashes_string_content`:
  - `map_hash_value(&Value::Float(-0.0)) == map_hash_value(&Value::Float(0.0))`;
  - two separately allocated `Value::Str("same".to_string())` values hash equally, `"same"` != `"other"`;
  - `Value::Int(7)` hashes deterministically and differs from `Value::Int(8)`; `Bool`/`Char` hashes are deterministic.
- `map_churn_grows_rehashes_and_preserves_dense_order`:
  - insert integer keys `0..40`; assert `len()==40`, every `find_index` resolves, and `ctrl.len() >= 64` after growth;
  - overwrite key 7: `insert` returns `Some(old)`, key order in `keys` is unchanged;
  - remove middle key 7: returns old, `keys` order is `0..6` then `8..40`, key 7 missing; reinsert 7 returns `None` and appends at end;
  - small map: insert keys `0..12` (`len() == 12`, `ctrl.len() == 16`, `used == 12`), remove key `5` (`len() == 11`, `used == 12`, `ctrl.len() == 16`), insert key `100` (not previously present; returns `None`) and assert the same-size tombstone rebuild kept `ctrl.len() == 16` while leaving `len() == 12`, `used == 12`, and dense key order `0,1,2,3,4,6,7,8,9,10,11,100`; remove keys `0` and `1` (`len() == 10`, `used == 12`, `ctrl.len() == 16`) and keep the ten survivors;
  - run 40 cycles on that small map: insert fresh key `200 + cycle` (assert returns `None`), assert its `find_index` resolves and `len() == 11`, then remove it (assert returns `Some` and `len() == 10`). Assert every cycle keeps `ctrl.len() == 16`, `used <= 12`, and all ten survivors reachable; record whether `used` decreased during an insert and assert that at least one cycle's insert triggered a same-size tombstone rebuild (no table doubling and no unbounded `used` growth).

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cargo test -p zyl-interp map_`

Expected: FAIL because `map.rs`/`MapData`/`map_hash_value` are not implemented and the module is not connected.

- [ ] **Step 3: Implement `MapData` and hashing**

In `crates/zyl-interp/src/map.rs`:

- Implement FNV-1a + splitmix64 `hash_bytes`/`hash_u64` with the same constants/algorithm as Task 1.
- `map_hash_value`: `Int(bits) -> hash_u64(bits as u64)`, `Bool(b) -> hash_u64(u64::from(b))`, `Char(ch) -> hash_u64(ch as u64)`, `Float(f)` canonicalizes `-0.0` to `+0.0` (`if *f == 0.0 { 0.0_f64 } else { *f }`) then `hash_u64(0.0_f64.to_bits() / f.to_bits())`, `Str(s) -> hash_bytes(s.as_bytes())`, unsupported key shapes -> `hash_u64(0)` (existing `key_eq` scope remains scalar/string, no `Ref` following in key equality/hash).
- Implement the same table algorithm as Task 2 over interpreter indices: `EMPTY=0x80`, `DELETED=0xFE`, 16-slot groups, min 16 slots, 75% max load, `h2 = (hash >> 57) as u8`, triangular group probing, first-deleted insertion candidate, cached hashes, same-size rebuild when tombstone pressure crosses load and doubling for live growth, no hasher calls during rebuild (`hashes` already cached). Use `Vec::len()` for `len` and `ctrl.len()` for slots; keep `keys`, `values`, `hashes` parallel and dense. `insert` computes the hash once, replaces a hit value in place (returning old value; incoming key is dropped by Rust without invoking Zyl `Drop`), appends misses in insertion order; `remove` removes key/value/hash at the dense index, shifts later entries by `Vec::remove` (or equivalent), decrements occupied slot indices above the removed index, sets the slot control byte to `DELETED`, leaves `used` unchanged, and returns the removed value; `find_index` confirms matches with the existing key equality semantics (import/move `key_eq` behavior into `map.rs` or pass an equality helper that matches it exactly: `Int`/`Bool`/`Char`/`Float`/`Str` only).

- [ ] **Step 4: Integrate `Value::Map` in the interpreter**

- In `value.rs`: add `Map(Rc<RefCell<MapData>>)` variant; import `crate::map::MapData`. Update `len()` (`Some(data.borrow().len())`), `kind_name()` (`"map"`), `default_value`: `Map` in opaque ADT branch returns `Value::Map(Rc::new(RefCell::new(MapData::new())))`, while `Vec`/`ArenaVec` keep `Value::Array`; add `Value::Map` arms to exhaustive formatting/matches (`format_value`/`format_value_untyped` use `"<map>"`).
- In `eval.rs`:
  - `MapNew` returns `Value::Map(Rc::new(RefCell::new(MapData::new())))`.
  - Add `map_cell` following `Value::Map` and `Value::Ref` to `Value::Map`.
  - `MapInsert`: use `map_cell(get_place(...))`; `None` -> `Value::Unit` as before; `Some(cell)` -> `let old = cell.borrow_mut().insert(key_v, value_v)` and return `Option::Some(old)` / `Option::None` with the existing Option ADT id lookup. Preserve old/new key Drop behavior (no explicit Zyl drop calls for incoming/overwritten keys).
  - `MapGet`: use `map_cell`; `find_index(&key_v)` -> clone `values[index]` into a fresh `Value::Ref` cell for `Some` (keep existing snapshot-reference behavior), else `None`; miss -> `None`; non-map -> `Value::Unit`.
  - `MapRemove`: use `map_cell`; `remove(&key_v)` -> `Some(old)` / `None`; no explicit drop for removed stored key/probe key.
  - Update `drop_value_typed` Map arm: match `Value::Map(data)`, clone `(keys, values)` out of the borrow (release the borrow), zip by index and call `drop_value_typed` on key then value front-to-back; replace the old `Value::Array` tuple logic. Keep the `Value::Ref` unwrap branch treating `Map` as a container type.
  - Leave `array_entries` for `Vec`; update comments that said maps are arrays/tuples.
  - Fix any remaining exhaustive `Value` matches reported by the compiler (including `format_value`, `kind_name`, helper fallbacks).

- [ ] **Step 5: Add the cross-engine fixture and registration tests**

Create `tests/std/map_swiss.zyl` and `.out` with deterministic sections and a failure counter (each check increments on failure; print labeled `fail=0` lines so expected output is compact and stable):

1. **Growth/churn int map** (`Map<int,int>`): insert 300 keys (`0..300`, value `i*10+1`), verify all gets/len/no replacements; overwrite every 17th key with `i*10+2` and verify old values/position/len; remove every 5th key and verify returned values, misses for removed keys, and hits for remaining keys; reinsert selected removed keys at the end and verify `None` returns and values; on a 10-entry map remove 5 keys then run insert/get/remove tombstone churn cycles and verify misses/hits/len.
2. **Scalar/string key shapes**: use typed locals where literal inference would be ambiguous (e.g. `let neg: i16 = -5;`). Cover `Map<u8,int>` (keys/values 200/255), `Map<i16,int>` (negative key), `Map<u32,int>`, `Map<bool,int>` (both booleans), `Map<char,int>` (`'a'`, `'z'`), `Map<float,int>` with `let zero: float = 0.0; let neg_zero: float = -zero;` inserting `neg_zero` and probing/overwriting with `zero` (assert same entry, len stays 1), and `Map<f32,int>` with `let z: f32 = 0.0; let nz: f32 = -z;` similarly; runtime-built `Map<string,int>` keys/growth/overwrite/remove/miss loop using a helper `fn key_for(i: int) -> string { let mut s = "k".to_string(); s.push_str(i.to_string().as_str()); s }`; `Map<&str,int>` with literal keys and probes plus a runtime-built local `string` key/probe built with `push_str` and kept alive through the map's drop. Check all overwrite/remove/miss/hit values.
3. **Drop/order fixture**: define `struct S { id: int }` with `impl Drop for S` printing `d<id> ` (no newline) in `drop`. Build `Map<int,S>` with ids `1,2,3,4`; overwrite key `2` with a new `S{id:20}` consuming the returned `Some(S{id:2})` (observe old value drop); remove key `3` consuming `Some(S{id:3})` (removed value drops; removed key is int); reinsert key `3` with `S{id:30}` at the end; scope the map so its drop prints stored values in dense order `1, 20, 4, 30`. Build a `Map<string,S>` with keys `"b","a","c"`/ids `5,6,7`, remove `"a"` consuming the returned `Some(S{id:6})` so id 6 drops at that point, reinsert `"a"`/id 8, and verify the map's own drop prints `5, 7, 8`. Print `fail=0` summary lines; the committed `.out` must match and pin the drop sequence and zero failures across all engines.

Add `assert_agrees("map_swiss");` immediately after `assert_agrees("map");` in `crates/zyl-driver/tests/std.rs`.

Add to `crates/zyl-driver/tests/cli.rs`:

```rust
#[test]
fn map_swiss_fixture_agrees_across_engines_including_jit() {
    let program = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/std/map_swiss.zyl");
    let expected = std::fs::read(program.with_extension("out")).unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .args([
                "run",
                &format!("--engine={engine}"),
                program.to_str().unwrap(),
            ])
            .output()
            .expect("run map swiss fixture");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(output.stdout, expected, "{engine} stdout");
    }
}
```

Run `cargo test -p zyl-driver --test std std_agrees_across_engines` and the new CLI test to verify interp/native/JIT agree with `.out`.

- [ ] **Step 6: Run interpreter and native/JIT regressions**

```powershell
cargo test -q -p zyl-interp
cargo build -q -p zyl-runtime --features crt-main
cargo build -q -p zyl-driver --bin zyl
cargo test -q -p zyl-driver --test std
cargo test -q -p zyl-driver --test cli map_swiss_fixture_agrees_across_engines_including_jit
cargo test -q -p zyl-driver --test cli map_string_keys_and_mutable_borrows_agree_across_engines
```

Expected: all pass; existing `map`, `determinism`, and `vec_drop` fixtures remain byte-identical.

- [ ] **Step 7: Commit**

```bash
git add crates/zyl-interp/src/lib.rs crates/zyl-interp/src/value.rs crates/zyl-interp/src/map.rs crates/zyl-interp/src/eval.rs tests/std/map_swiss.zyl tests/std/map_swiss.out crates/zyl-driver/tests/std.rs crates/zyl-driver/tests/cli.rs
git commit -m "perf: mirror SwissTable map in interpreter"
```

---

### Task 4: Self-hosted bootstrap emitter Map layout and drop glue

**Files:**
- Modify: `bootstrap/src/llvm_emit.zyl` (`em_llvm_ty`, `em_size_align`, Map drop arm, runtime declarations)
- No MIR text or sema changes.

**Interfaces:**
- Consumes: Map header layout and `zyl_map_free` ABI from Task 2.
- Produces: bootstrap LLVM emission with nine-field Map type, 72-byte/8-aligned inline layout, byte-stride key/value drop loop, and `zyl_map_free` call.

- [ ] **Step 1: Update bootstrap Map layout**

In `bootstrap/src/llvm_emit.zyl`:

- In `em_llvm_ty`, separate `Map<` from `Vec<`: `Map` returns `"{ ptr, ptr, i64, i64, ptr, ptr, ptr, i64, i64 }"`, `Vec` keeps `"{ ptr, i64, i64 }"`.
- In `em_size_align`, split `Map<` from `Vec<`: Map is `{ size: 72, align: 8 }`; Vec stays `{ size: 24, align: 8 }`.
- In the `Map` drop arm of `em_drop_at` (currently around line 6567), replace the triple load and `zyl_vec_free` path: load `{ ptr, ptr, i64, i64, ptr, ptr, ptr, i64, i64 }` from `addr`, extract `keys` (field 0), `values` (field 1), `len` (field 2), and `cap` is not needed. Compute key/value sizes and alignments via `em_size_align` (pass the raw sizes/alignments to `zyl_map_free`, which clamps internally; for the loop offsets compute `key_stride = max(key_size, 1)` and `val_stride = max(val_size, 1)`). When either key or value needs drop, keep the existing loop structure/phi style but compute byte GEPs `keys + i * key_stride` and `values + i * val_stride` and call `em_drop_at` on the key then the value for each entry. After the optional loop, always emit `call void @zyl_map_free(ptr <addr>, i64 key_size, i64 key_align, i64 val_size, i64 val_align)` (even when neither element needs drop, to release storage). Remove the entry-field/`esa`/`val_off`/`zyl_vec_free` logic for Map.
- In the runtime declarations section, add `declare void @zyl_map_free(ptr, i64, i64, i64, i64)` (keep existing `zyl_vec_free` declaration for Vec).

- [ ] **Step 2: Run bootstrap parity gates**

```powershell
cargo test -q -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0
cargo test -q -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs
cargo test -q -p zyl-driver --test bootstrap bootstrap_stage2_fixpoint
```

Expected: all pass; bootstrap MIR output is unchanged (rvalue names/printing untouched) and LLVM/stage-2 gates still compile/run/fixpoint. If the full gates are skipped by host tool availability, report that explicitly rather than claiming them green.

- [ ] **Step 3: Commit**

```bash
git add bootstrap/src/llvm_emit.zyl
git commit -m "fix: emit nine-field Map layout in bootstrap backend"
```

---

### Task 5: Final verification and recorded slice results

**Files:**
- Modify: `eval/RESULTS.md` (append the insertion-ordered SwissTable `Map` measurement section)
- Modify: `docs/superpowers/specs/2026-12-27-swiss-table-map-design.md` (`Status: implemented`)
- Scratch only: post-change benchmark executables/JSON in `E:\Temp\opencode\`

**Interfaces:**
- Consumes: Task 1 baseline checksums/medians, Task 2–4 green implementation and gates.
- Produces: recorded before/after int-key and string-key timing table plus final verification evidence.

- [ ] **Step 1: Run the complete relevant gate set**

```powershell
cargo test -q -p zyl-runtime
cargo test -q -p zyl-interp
cargo test -q -p zyl-codegen
cargo build -q -p zyl-runtime --features crt-main
cargo build -q -p zyl-driver --bin zyl
cargo test -q -p zyl-driver --test std
cargo test -q -p zyl-driver --test cli map_swiss_fixture_agrees_across_engines_including_jit
cargo test -q -p zyl-driver --test cli map_string_keys_and_mutable_borrows_agree_across_engines
cargo test -q -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0
scripts\eval.ps1 --compare
```

Expected: every command exits 0; comparison-suite programs and all cross-engine fixtures keep byte-identical stdout/exit behavior. Run the full bootstrap LLVM/stage-2 gates from Task 4 in this verification cycle too (or confirm their Task 4 run is still current after any code changes).

- [ ] **Step 2: Measure the post-change release binaries**

Rebuild release runtime/driver and the same two scratch workloads, verify their stdout checksums equal the Task 1 baselines exactly, then take median of five timed runs after one warm-up:

```powershell
cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver --bin zyl
target\release\zyl.exe build --release E:\Temp\opencode\zyl-map-bench-int.zyl -o E:\Temp\opencode\zyl-map-bench-int-after.exe
target\release\zyl.exe build --release E:\Temp\opencode\zyl-map-bench-string.zyl -o E:\Temp\opencode\zyl-map-bench-string-after.exe
E:\Temp\opencode\zyl-map-bench-int-after.exe
E:\Temp\opencode\zyl-map-bench-string-after.exe
hyperfine --warmup 1 --runs 5 --export-json E:\Temp\opencode\zyl-map-int-after.json E:\Temp\opencode\zyl-map-bench-int-after.exe
hyperfine --warmup 1 --runs 5 --export-json E:\Temp\opencode\zyl-map-string-after.json E:\Temp\opencode\zyl-map-bench-string-after.exe
```

Compare each after checksum to its before checksum (must be identical). Compute each median from the sorted five JSON `times`; record before/after/change. Reject a neutral or slower result and investigate before documenting it.

- [ ] **Step 3: Record results and finish the design status**

Append a `## Insertion-ordered SwissTable Map` section to `eval/RESULTS.md` containing:
- date and host (`2026-12-27`, Windows x86-64),
- workload descriptions and the identical checksums for the int-key and string-key programs,
- before median / after median in ms and speedup for both workloads (median of five release-binary runs after one warm-up),
- a note that all std/CLI cross-engine fixtures (including `map_swiss`, `map`, `determinism`, `vec_drop`, and `zword`) kept byte-identical stdout/exit behavior.

Set `Status: implemented` in the design doc. Commit:

```bash
git add eval/RESULTS.md docs/superpowers/specs/2026-12-27-swiss-table-map-design.md
git commit -m "docs: record SwissTable map slice results"
```

## Self-Review

- **Spec coverage:** Task 1 covers deterministic hash helpers and pre-change measurements; Task 2 covers the nine-field header, SwissTable algorithm, new runtime ABI/ownership/abort rules, generated comparator/hash callbacks, codegen layout/lowering/drop glue, JIT symbols, and runtime tests; Task 3 covers the dedicated interpreter representation, same table/ordering/drop semantics, scalar/string/float key shapes, growth/churn/drop fixtures and three-engine registration; Task 4 covers the self-hosted bootstrap layout/drop/declaration update; Task 5 covers full gates and recorded measurements. Non-goals (sema/MIR/std::hash/Vec/ArenaVec/Box/syntax) are excluded by the Global Constraints and task file lists.
- **Step scan:** Each step has an exact file, signature/contract, test name/assertions, or command; implementation bodies are left to the builder except the table invariants the spec fixes. No TBD/placeholder steps.
- **Type consistency:** `MapHeader` field order/types and `MapHash`/`MapCmp` callbacks match across runtime ABI, codegen declarations/call sites, JIT symbols, and bootstrap LLVM type. `map_header` returns `(key_ty, val_ty, header_addr)`, used consistently by Map lowerings. `MapData` methods and `map_cell`/`Value::Map` integration match across `map.rs`, `value.rs`, and `eval.rs`. `zyl_map_get` includes **both** `key_size` and `val_size` everywhere (design doc ABI amended to add `key_size` during plan review, since `get` must locate `keys + idx * key_stride` for comparator confirmation); `zyl_map_insert`/`remove`/`free` parameter lists match runtime, codegen, and JIT registrations.
- **Review Focus:** Each of the six listed failure modes names a runtime/interpreter/fixture test in Tasks 2–3; the bootstrap layout/drop update is covered by Task 4 parity gates.
- **Design alignment:** The design doc's `zyl_map_get` entry-point line was amended with `key_size` (commit together with this plan); all other layout, algorithm, ownership, interpreter, bootstrap, and verification requirements map to Tasks 1–5 above.
- **Proportion:** The plan keeps task bodies to interfaces, invariants, compact test assertions, and exact commands; it does not transcribe the full Rust implementation or fixture source.
