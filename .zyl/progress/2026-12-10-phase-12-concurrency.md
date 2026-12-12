# Phase 12 progress — concurrency

**Started:** 2026-12-10 (after Phase 11)
**Status:** complete — commit `a764786` plus user `Drop` (`2b5135b`); Windows + Linux gates green 2026-12-12.

## Done — threads, locks, channels, atomics, Send checking

- Runtime (`zyl-runtime`): OS threads (`zyl_thread_spawn/join` with
  generated adapters), spinlock mutexes by handle, condvar rwlocks,
  bounded channels (counted endpoints, blocking send/recv, close),
  i64 atomics with explicit ordering bytes.
- Stdlib Zyl surface (`std::sync`, `std::thread`, `std::rc`):
  `Mutex`/`RwLock` + guards (`get`/`get_mut` borrow from the guard;
  consuming `unlock(self)` makes use-after-unlock a move error),
  `AtomicInt`/`AtomicBool` with explicit `Ordering`,
  `Sender`/`Receiver` + `channel::<T>(cap)`, `Nursery<R>`
  (spawn/join_all/cancel/is_cancelled), `thread::spawn`,
  `Rc<T>`/`clone`/`get`/`release`.
- Compiler intrinsics in sema (registered like Vec/Map) lowering to
  sync MIR rvalues; native codegen over the runtime; interpreter
  runs a cooperative scheduler (spawn registers a task; join/recv/
  send-full/lock-contention run pending tasks in spawn order), so
  traces are deterministic.
- `Send`/`Share` structural inference in MIR lowering: primitives
  and containers of `Send` types are `Send`; `Mutex<T>`/`RwLock<T>`/
  `Sender<T>` are `Send` iff `T: Send`; `Rc<T>`, raw pointers, and
  `Nursery` are `!Send`. Violations are `E4011` at spawn captures
  and channel sends (e.g. capturing `Rc` in a spawned closure).
- Turbofish type arguments now seed generic inference in sema
  `call_fn` (previously only `std::mem` intrinsics consumed them).
- Fixtures: `tests/std/sync.zyl` (mutex, atomics, spawn/join,
  nursery, channel, rwlock, nursery+channel pipeline) byte-identical
  across engines; driver test asserts `E4011` for the `Rc` race.

## Exceptions (final status 2026-12-12)

- **User `Drop` — closed** (`2b5135b`). Guards carry an `active` flag
  and release on scope exit; `Nursery::drop` joins; endpoints and `Rc`
  refcount down. Pinned by `tests/std/sync.zyl` (identical trace on
  both engines) and `panic_runs_drop_innermost_first_on_all_engines`.
- **Deterministic scheduler — closed**: `zyl run|test --engine=interp
  --workers=N` runs spawn-order batches; `--workers=1` and `--workers=4`
  produce identical traces (pinned).
- **Compare-exchange — closed**: `AtomicInt`/`AtomicBool`
  `compare_exchange` → `(old, swapped)`, both engines.
- Cancellation is cooperative — **by design** (`cancel()` sets the
  flag, children may poll `is_cancelled()`; no preemption).
- Panics in spawned threads terminate the process natively — **by
  design** and matching the unwind-then-terminate model at process
  granularity.
