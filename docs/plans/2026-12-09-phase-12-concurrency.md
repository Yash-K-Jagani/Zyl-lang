# Phase 12 — Concurrency

**Goal:** Share memory safely or not at all.

**Outcome:** OS threads, `Mutex`, `RwLock`, channels, atomics, `Send`/`Share` auto traits, and structured concurrency as the only spawn form.

**Time:** ~6 weeks.
**Depends on:** Phase 11 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §16, §18.6.

## Deliverables

- [ ] `thread::spawn` returns a join handle; a nursery owns its children and cannot outlive them.
- [ ] `Mutex<T>` and `RwLock<T>` guard data, not code; the lock returns a borrow tied to the guard, so use-after-unlock does not type-check.
- [ ] Channels: `Sender<T>` / `Receiver<T>`, bounded by default, send moves the value.
- [ ] Atomics: the integer and bool set, with ordering as an explicit enum.
- [ ] `Send` and `Share` are auto traits, inferred structurally. `Rc`-like types are `!Send`; `Mutex<T>` is `Share` when `T: Send`.
- [ ] No detached threads. Leaving a nursery without joining is an error unless the nursery cancels.
- [ ] Cancellation: a nursery can cancel its children; a cancelled thread unwinds and runs `Drop`.
- [ ] A deterministic scheduler mode for tests (`--workers=1` and `--workers=4` must produce the same trace).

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
