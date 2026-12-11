# Phase 12 — Concurrency

**Goal:** Share memory safely or not at all.

**Outcome:** OS threads, `Mutex`, `RwLock`, channels, atomics, `Send`/`Share` auto traits, and structured concurrency as the only spawn form.

**Time:** ~6 weeks.
**Depends on:** Phase 11 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §16, §18.6.

## Deliverables

- [x] `thread::spawn` returns a join handle; a nursery owns its children and cannot outlive them. (Nursery `Drop` calls `join_all`; explicit `join_all`/`cancel` also exist.)
- [x] `Mutex<T>` and `RwLock<T>` guard data, not code; the lock returns a borrow tied to the guard, so use-after-unlock does not type-check. (Guard `get`/`get_mut` borrow from the guard; consuming `unlock(self)`.)
- [x] Channels: `Sender<T>` / `Receiver<T>`, bounded by default, send moves the value.
- [x] Atomics: the integer and bool set, with ordering as an explicit enum. (load/store/fetch_add/compare_exchange; CAS is weak.)
- [x] `Send` and `Share` are auto traits, inferred structurally. `Rc`-like types are `!Send`; `Mutex<T>` is `Share` when `T: Send`. (Checked at spawn captures and channel sends, E4011.)
- [x] No detached threads. Leaving a nursery without joining is an error unless the nursery cancels. (Nursery `Drop` joins every child, so leaving the scope is the join; handles are never detached by the API.)
- [x] Cancellation: a nursery can cancel its children; a cancelled thread unwinds and runs `Drop`. (Cooperative flag + join.)
- [x] A deterministic scheduler mode for tests (`--workers=1` and `--workers=4` must produce the same trace). (`zyl run|test --engine=interp --workers=N`: the interpreter runs spawned tasks in spawn-order batches of at most N, so the trace is worker-count-invariant; native scheduling is the OS's and the flag rejects non-interp engines. Covered by `workers_1_and_4_produce_the_same_trace_under_interp`.)

## Gate

```console
$ zyl test tests/concurrency/          # corpus under TSan-equivalent checks
$ zyl run tests/concurrency/race_rejected.zyl
error[E4xxx]: `Rc<Counter>` cannot be sent between threads
$ zyl run --workers=1 tests/concurrency/pipeline.zyl | sha256sum
$ zyl run --workers=4 tests/concurrency/pipeline.zyl | sha256sum   # identical
```

Safe code cannot produce a data race: the corpus contains only rejected attempts, and every accepted program passes the race detector.

## Risks

- **Async creep.** Not in 1.0. The design says so, and the plan does not reopen it.
- **Determinism vs. parallelism.** The trace contract is the gate; a scheduler that changes output with worker count is a defect.
- **Auto-trait inference regressions.** `Send`/`Share` are inferred in one place and tested against `dyn` and closures.
