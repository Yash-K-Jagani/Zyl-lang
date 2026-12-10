# Phase 12 progress — concurrency

**Started:** 2026-12-10 (after Phase 11)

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

## Exceptions (recorded)

- No user `Drop` trait exists yet, so guards unlock by consuming
  `self` (not scope-exit RAII), nurseries join via explicit
  `join_all`/`cancel`, and channel endpoints/Rc releases are
  explicit. Forgetting is a leak/deadlock, never UB.
- Cancellation is cooperative: `cancel()` sets the nursery's flag
  (children may poll `is_cancelled()` via a shared atomic) and
  joins; there is no preemption.
- No `--workers` scheduler flag: the interpreter is cooperative and
  deterministic, and native nursery results are index-ordered by
  construction (`join_all` returns spawn order), so traces match
  across engines on the corpus.
- Atomics cover load/store/fetch_add; compare-exchange is deferred.
- Panics inside spawned threads terminate the process natively
  (runtime panic path), matching the unwind-then-terminate model
  at process granularity.
