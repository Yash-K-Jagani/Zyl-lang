# Insertion-ordered SwissTable `Map` (design)

Date: 2026-12-27
Status: implemented

## Intent

The prelude `Map<K, V>` is a raw `{ptr, len, cap}` buffer of `{key, value}`
entries. Every `insert`, `get`, `contains`, and `remove` linearly scans it,
in both native/JIT code through the runtime and in the interpreter. This is
already a measured comparison-suite cost in map-heavy programs and will get
worse as inputs grow.

This is the second measured runtime slice. It replaces the prelude map with a
Blood-style ordered SwissTable: dense keys and values keep insertion order,
while a separate control-byte/index table with cached hashes makes average
lookup and insertion constant-time. The language surface stays at Zyl 1.0.

## Goals

- Make `Map::get`, `Map::contains`, and `Map::insert` average O(1) for native
  and JIT programs, and mirror the same table algorithm in the interpreter.
- Keep dense insertion order: overwrites leave an entry in place, removal
  shifts later entries without changing their order, and reinsertion appends
  at the end. Entry drop order remains front-to-back, key then value per pair.
- Preserve existing operation results and key-equality semantics for all
  currently supported key shapes (`int` and scalar integral types, `bool`,
  `char`, `float`/`f32`, `string`, `&str`, and the existing raw-byte fallback).
- Replace the current linear map implementation and its runtime entry points
  in one coherent change, including codegen, JIT symbol wiring, drop glue,
  interpreter representation, and runtime tests.
- Measure the change against the current linear map with deterministic
  workloads and record checksums and timings with the slice.

## Non-goals

- No new syntax, methods, trait bounds, or type-system features. The prelude
  surface remains `new`, `insert`, `get`, `contains`, `remove`, `len`, and
  `is_empty`. No `keys`/`values`/iteration/reserve/`with_capacity` API.
- No change to `std::hash::HashMap` (the pure-Zyl demonstration container);
  only the prelude `Map` uses this new layout.
- No randomized hashing or HashDoS resistance. Like Blood's ordinary map,
  this is a fast deterministic unseeded map for trusted keys. `SecureMap`
  style protection is a separate future feature.
- No change to key ownership/drop behavior on overwrite or removal, including
  the current treatment of the incoming key on overwrite and the removed
  stored key and by-value probe key on remove. Those are separate
  ownership-model decisions.
- No new recoverable out-of-memory error surface; map allocation failure or
  size overflow aborts the process without exposing a partial map state.
- No extension of cross-engine key equality to aggregate/struct/tuple keys.
  Native codegen keeps its raw-byte equality fallback for those types, and
  the interpreter keeps its existing scalar/string `key_eq` scope; that
  pre-existing divergence is unchanged.
- No release-binary-size or build-caching work in this slice.

## Approaches considered

- **Packed hashed buffer behind new map entry points.** Keep `{ptr, len, cap}`
  and raw entry storage, append hash metadata after the entries in the same
  allocation, and add hash-aware runtime entry points and a map-specific
  free. Much smaller blast radius, but keeps the raw entry/interleaved layout
  and adds a compatibility layer around it.
- **Runtime side table keyed by entry-buffer pointer.** Leave the buffers
  untouched and keep hash metadata in a global registry keyed by the current
  entry pointer. Avoids layout changes, but pointer lifetime/reuse, cleanup
  hooks, and global synchronization make it fragile and constrain concurrent
  maps.
- **Full Blood-style SwissTable layout (selected).** Replace the prelude
  map's value layout and runtime contract with dense parallel key/value
  buffers plus control bytes, slot-to-entry indices, and cached hashes. This
  is the largest one-time change, but it gives the runtime full ownership of
  the table, avoids compatibility compromises, and leaves a durable base for
  future map features and optimizations. The user chose this approach over
  the smaller compatibility-preserving options.

## Constraints

- Zyl 1.0 language surface stays frozen.
- The internal runtime map ABI changes in lockstep with codegen and JIT
  symbol registration. Old linear `zyl_map_*` signatures are replaced, not
  kept alongside the new ones; Zyl binaries link their runtime statically, and
  JIT resolves symbols from the current process. External callers of the old
  internal runtime symbols are not a supported surface.
- Native and JIT share the runtime implementation. The interpreter must
  produce byte-identical observable behavior for the same program, including
  drop output and failure/miss behavior.
- `zyl-runtime` keeps no external crate dependencies.
- Map storage is independent per map: no global map registry, no shared lock,
  and no hidden process-wide seed or state. Hash values and table layout are
  internal details, not observable API.

## Design

### Value layout and shared ABI

`Map<K, V>` stops sharing `Vec`'s `{ptr, len, cap}` opaque layout. Its value
becomes a fixed nine-field inline header, equivalent to this `#[repr(C)]`
runtime struct and an LLVM struct of nine pointer/`i64` fields:

```text
keys:    ptr      // dense key buffer, capacity cap (stride = max(key_size, 1))
values:  ptr      // dense value buffer, capacity cap (stride = max(val_size, 1))
len:     i64      // live entries
cap:     i64      // dense buffer capacity
ctrl:    ptr      // control bytes, length slots
idx:     ptr      // slot -> dense entry index (u64 per slot), length slots
hashes:  ptr      // cached 64-bit hashes, length cap, in entry order
slots:   i64      // table slots, 0 when empty, otherwise power of two >= 16
used:    i64      // occupied slots plus tombstones
```

The empty map has zero pointers and zero counters. Dense keys and values are
parallel arrays: entry `i` is `keys[i]` and `values[i]`, and the pair order is
insertion order. A map value can be moved by copying the header; pointers
inside the header remain owned by the moved-to location.

Why this shape: it is close to Blood's ordered `Map` (dense keys/values,
control bytes, entry indices, cached hashes) while using Zyl's fixed 64-bit
counters. `u64` slot indices avoid a second 32-bit capacity ceiling and match
the existing `i64` LLVM counters. The header keeps table state local to each
map and needs no allocation for an empty `Map::new()`.

### Table algorithm

- Slots are power-of-two, minimum 16, grouped into 16-byte control groups.
  `groups = slots / 16`.
- Control bytes: `0x80` = empty, `0xFE` = deleted tombstone, `0x00..=0x7F` =
  occupied with the key's 7-bit `h2` tag. `h2` is the top seven bits of the
  cached 64-bit hash.
- A probe starts at group `home = hash & (groups - 1)` and visits groups by
  triangular probing over the power-of-two group count, scanning all 16
  lanes of each control group. Lookup checks only lanes whose tag equals
  `h2`, reads `idx[slot]`, and confirms equality with the typed comparator.
  An empty control byte ends a failed search. A deleted byte is skipped and
  remembered as an insertion candidate.
- Maximum load is `slots - slots / 4` (75%). `used` counts occupied plus
  deleted slots. If an insertion would reach the load limit, rebuild the
  table at the same size when tombstone pressure caused it, or double slots
  until the live count fits (`slots >= 16`, max load at least `len + 1`).
  A rebuild clears every control byte to empty and re-places indices from the
  cached hashes in entry order, without calling the key hasher again.
- Entry capacity is independent of table slots. `cap` begins at 0, grows by
  doubling to at least 8 when `len == cap`, copies the live keys, values, and
  hashes, and frees the old buffers. Table slots grow only when the load
  threshold requires it.
- `remove` finds the slot, shifts later keys, values, and hashes down by one
  (preserving insertion order), decrements every occupied slot index greater
  than the removed entry index, marks that slot deleted, and decrements `len`;
  `used` stays unchanged. Reinserting the same key later appends at the end.
  Only the removed value is returned to the caller; the removed stored key
  and the by-value probe key are not dropped by the map operation, preserving
  current behavior in both engines.
- Overwrite finds an existing entry by key, copies the old value to the
  caller's `out_old`, copies the new value into the same dense value slot, and
  leaves key identity, entry position, hash, and table index untouched.
- All byte movement is by memcpy/memmove over element sizes, so owning keys
  and values move without being dropped during growth or shift.

### Equality, hashing, and probes

The runtime receives both callbacks from generated code:

```text
cmp(a, b) -> 1 when equal, 0 otherwise     (existing convention)
hash(key) -> u64                           (new)
```

The equality contract is `cmp(a, b) == 1` implies `hash(a) == hash(b)`; the
map probes by hash and always confirms with `cmp`, so hash collisions remain
correct. A per-key-type codegen hasher mirrors `map_cmp`'s key shapes:

- integral types, `bool`, and `char`: hash the value's fixed-width bit pattern
  normalized to 64 bits;
- `float`/`f32`: canonicalize `-0.0` to `+0.0` before hashing, because
  existing equality treats them as equal; NaNs remain unequal as today;
- `string` and `&str`: follow the existing reference/fat-value coercion and
  hash the buffer contents, not the string header's pointer/capacity;
- other key types: hash the raw key bytes, matching the existing raw-byte
  equality fallback. This fallback remains native-only, matching the existing
  interpreter `key_eq` scope; aggregate keys are not added to cross-engine
  equality in this slice.

The runtime exposes small hash helpers so generated callbacks do not need
their own loop code: a byte helper (deterministic FNV-1a followed by a fixed
64-bit avalanche/mix) and a 64-bit helper using the same finalizer. The
interpreter uses the same helper contract on its value representations. Hash
outputs are internal and need not be promised across implementations, but
equal keys must hash equally within each engine.

Randomization is deliberately absent: the hash is deterministic, matching
the project's deterministic-output requirement and Blood's trusted-key map
model. `std::hash`'s visible FNV-1a functions are not changed.

### Runtime ABI and operations

`zyl-runtime` owns the header operations. Planned entry points (names may be
kept under the existing `zyl_map_*` family):

```text
zyl_map_insert(map, key_size, key_align, val_size, val_align,
               key, value, hash, cmp, out_replaced, out_old) -> ()
zyl_map_get(map, key_size, val_size, key, hash, cmp) -> *const value
zyl_map_remove(map, key_size, val_size, key, hash, cmp, out_old) -> i32
zyl_map_free(map, key_size, key_align, val_size, val_align) -> ()
zyl_map_hash_bytes(ptr, len) -> u64
zyl_map_hash_u64(bits) -> u64
```

- `map` points to the inline header, so runtime operations update `len`,
  `cap`, pointers, `slots`, and `used` in place. Generated code no longer
  reloads/stores a three-word triple after each operation.
- `insert` writes `out_replaced` (0/1); on hit it writes the old value to
  `out_old`; on miss it appends key/value/hash after ensuring entry and table
  capacity. The incoming key is not stored or otherwise newly dropped on a
  hit, preserving current semantics.
- `get` is read-only and returns a pointer into the dense values buffer
  (`values + idx * max(val_size, 1)`), or null; `key_size` (to locate
  `keys + idx * max(key_size, 1)` for comparator confirmation) and `val_size`
  are therefore part of its ABI. The returned reference is valid for the
  borrow that produced it; mutation/reallocation while it is held is already
  rejected by the borrow checker.
- `remove` returns 1 when present and copies the removed value to `out_old`,
  updating the header length itself; it returns 0 and leaves the header alone
  when absent.
- `free` frees the dense key buffer, dense value buffer, control bytes, index
  slots, and hash buffer, then zeroes the header. Codegen drops live keys and
  values before calling it.
- Buffer allocations use `stride = max(element_size, 1)` and align at least 1;
  zero-sized key/value types are moved by zero bytes and never dereferenced.
  Allocation sizes are checked for overflow. Map allocation failure or size
  overflow is an unrecoverable runtime abort: allocate/validate all required
  new storage before mutating the header or out-parameters. There is therefore
  no partially updated map state and no status return; a failed allocation
  never reaches codegen's `out_replaced`/`out_old` reads.

The runtime map's metadata and key/value buffers are ordinary `zyl_alloc`
allocations with exact sizes and alignments, so the map free path can release
them symmetrically. No entries are stored as a `Vec` and no `zyl_vec_free`
call remains in map drop glue.

### Codegen and JIT

- `zyl-codegen` gives `Map` its own nine-field LLVM type instead of sharing
  `Vec`'s triple. `len` reads field 2. Map places use a map-specific header
  helper; `vec_parts` remains for `Vec`.
- `MapNew` builds a zeroed nine-field aggregate. `MapInsert`, `MapGet`, and
  `MapRemove` pass the header address, element sizes/alignments, and the
  generated key callbacks to the new runtime functions. The existing
  `Option` construction and `contains` tag test stay in codegen.
- A generated `map_hash` function is cached per key type beside `map_cmp`.
  String/`&str` handling, float signed-zero handling, and raw-byte fallback
  must agree with the comparator for the same key type.
- Map drop glue loads `keys`, `values`, and `len`; for each live entry it
  drops the key then the value (same order and count as today), then calls
  `zyl_map_free` with key/value sizes and alignments. Map drop glues and panic
  cleanup use the same path.
- `zyl-driver` JIT symbol wiring registers the new map operations plus
  `zyl_map_free` and the hash helpers. The old linear map declarations are
  removed.
- The self-hosted `bootstrap/src/llvm_emit.zyl` has a hard-coded old Map
  triple in its drop layout. Update that layout/drop arm to the new header
  even though its Map intrinsic operation lowering is already out of its
  current scope and its LLVM corpus has no Map execution test. Bootstrap MIR
  text remains unchanged (`map_new`/`map_insert`/`map_get`/`map_remove`).

### Interpreter

- Replace the interpreter's "map is a `Value::Array` of tuples" convention
  with a dedicated map value holding dense keys and values plus `ctrl`, `idx`,
  `hashes`, `used`, `len`, and `slots` (or an equivalent representation with
  the same algorithm). Keep following `Value::Ref` for borrowed map places.
- Use the same table sizing, 75% load threshold, control-byte tags, triangular
  probing, tombstone handling, rehash-from-cached-hashes, dense shift on
  remove, and insertion-order semantics as the runtime.
- Hash interpreter scalar/string keys with the same canonicalization contract
  as native (`-0.0 == 0.0`, string content, stable finalizer) and keep the
  existing `key_eq` semantics for equality confirmation. The interpreter keeps
  its existing supported key scope (scalars and strings); aggregate-key
  equality remains native-only as today. Preserve current reference return
  behavior for `get` and current overwrite/remove behavior, including not
  invoking `Drop` for removed stored keys or by-value probe keys.
- Update value length, drop, cloning/move behavior, and any exhaustive value
  matches needed for the new variant. Dropping a map drops entries in dense
  insertion order, key then value per pair, so observable `Drop` output stays
  aligned with native/JIT.

### Unchanged

- Sema method signatures, MIR rvalue names/printing, borrow checking, and the
  Zyl 1.0 prelude surface.
- `std::hash` and `std::hash::HashMap`.
- `Vec`, `ArenaVec`, and `Box` layouts and operations.

## Verification

- Runtime unit tests: insert/get/overwrite/remove for scalar keys; buffer
  growth through multiple entry and table resizes; tombstone-heavy churn
  triggering same-size rehash; misses; middle removal preserving order and
  slot indices; reinsertion appending at the end; empty-map/free behavior;
  zero-sized element strides where the runtime API permits.
- Cross-engine std/CLI fixtures (interpreter, native, JIT; byte-identical
  stdout and drop output):
  - existing `tests/std/map.zyl`, `determinism.zyl`, and `vec_drop.zyl` stay
    green;
  - a new growth/churn fixture with enough deterministic entries to force
    entry growth, table growth, tombstone rehash, overwrite position
    preservation, removal/reinsertion ordering, misses after removals, and
    string/`&str` content keys built at runtime;
  - scalar/string key shapes (`int`, other integer widths where usable,
    `bool`, `char`, `float` including `-0.0`/`0.0`, `string`, `&str`) and
    drop order for stored entries and values with `Drop` implementations
    (`Map<int, S>` and comparable scalar-key forms). Aggregate/struct keys and
    `Drop` keys that would rely on native-only raw-byte equality stay outside
    the cross-engine fixture scope.
- Existing gates: `cargo test -p zyl-runtime`, building
  `zyl-runtime --features crt-main`, `cargo test -p zyl-driver --test std`,
  the map CLI cross-engine test, bootstrap MIR/LLVM/stage-2 fixpoint gates,
  and `scripts/eval.ps1 --compare`. Relevant workspace packages such as
  `zyl-codegen`, `zyl-interp`, and `zyl-driver` must build/test cleanly.
- Measurement: build release binaries for the pre-change baseline and the new
  implementation, run deterministic int-key and string-key workloads that
  mix unique inserts, overwrites, hit/miss lookups, removals, and checksummed
  reads, and record identical checksums plus median-of-five timing in
  `eval/RESULTS.md`. The existing `zword` comparison program remains a parity
  and regression check; its startup-dominated process timing is not the
  primary scaling measurement.

## Left to the builder

- Exact helper names, internal Rust function decomposition, group-scan loop
  shape, hash finalizer constants, and table growth helper factoring, within
  the layout and behavior above.
- Test fixture file names and exact deterministic workload sizes/fixtures,
  provided they exercise the listed growth, churn, ordering, key-shape, and
  drop cases and produce stable checksums.
- Whether small non-semantic optimizations (for example clearing a graveyard
  when the map becomes empty) are included, as long as observable behavior
  and the stated layout contract do not change.
