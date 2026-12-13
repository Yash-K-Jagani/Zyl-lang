# 1.1 — Async and effects (design)

**Status:** stage 1 implemented 2026-12-13 (thread-backed futures via
free-spawn handles). Stage 1b landed 2026-12-13 (session): explicit
nursery ownership via `nursery.spawn_async(direct_async_call)` and
the `sleep_ms` surface. The poll executor (stage 2) remains future
work; its blockers and the closure-env drop gap are recorded in the
exceptions ledger. Builds on Phase 12
(threads, nurseries, channels, `Send`/`Share` auto traits) and the
master plan's constraints for this slice: the ownership and
concurrency models are settled, and there is **no `Pin`** — lifetimes
never appear in source (DESIGN lifetime policy), so async must not
introduce an annotation burden either.

## Principles carried over (non-negotiable)

- **Structured only.** The nursery is the only spawn form today; async
  inherits that. A future handle is owned by a nursery (or a local
  scope) and dropping it cancels and joins — never detaches.
- **No annotations.** No lifetimes, no `Pin`, no executor generics in
  user code. The compiler computes what it needs or restructures the
  error into "split the borrow / pass an index / take ownership"
  (the lifetime policy's existing remedy).
- **Deterministic where the engine is.** The interpreter's
  `--workers` scheduler runs spawned tasks in spawn-order batches;
  async tasks on interp must produce identical traces at `--workers=1`
  and `--workers=N`, exactly as threads do today.
- **Checked semantics unchanged.** Panics unwind through await points
  running `Drop` for state live at the suspend point, innermost
  first, as everywhere else.

## Surface (proposed)

```zyl
async fn fetch(url: string) -> Result<string> {
    let text = read_url(url).await?;
    Ok(text)
}

fn main() -> () {
    let mut n = Nursery::new();
    let h = n.spawn_async(fetch("https://example"));
    let text = h.await;          // Result<string>
}
```

- `async fn` — calling it starts a task under the current nursery
  (the nursery is ambient in the same way arena blocks are: the
  enclosing `Nursery` value owns the handle).
- `.await` — postfix on a handle; yields the task's `R`.
- Await points inside an async body: nested `.await`, channel
  `send`/`recv`, `sleep(dur)`. Everything else is ordinary code.
- "Effects" in v1 is exactly this one capability — suspension — with
  the nursery/executor as its handler. Algebraic effect handlers are
  out of scope; `Result` + `?` remains the error channel.

### Eager, not lazy (deliberate divergence from Rust)

Rust futures are inert until polled. Zyl tasks are **eager**: calling
an async fn schedules it on the nursery's executor immediately, and
`.await` collects the result. This matches the existing nursery
semantics (`spawn` starts work now), keeps the no-detached-spawn rule
total (a handle that is never awaited still ran under an owner), and
makes drop-to-cancel well-defined. Laziness can be added later as an
opt-in only if a real workload needs it.

## Lowering stages

1. **Thread-backed futures (v1).** `async fn` lowers exactly like
   nursery `spawn` today: a closure instance on the executor's thread
   pool, `.await` is `join`, capture checking reuses the existing
   `Send` check at lowering (`E4011`). The interpreter needs no new
   machinery — the deterministic scheduler already batches spawned
   work. This ships the typing, ownership, cancellation, and
   determinism rules with zero new runtime.
   *As landed:* handles come from the existing free-spawn machinery
   (`ThreadSpawn`/`ThreadJoin`); `nursery.spawn_async` ownership is
   deferred (open question 1 below applies to stage 1b). Async trait
   methods are diagnosed `E2009`. Known limitation: closure
   environment captures are not dropped by spawn machinery (all
   engines, pre-existing) — a `D` parameter moved into a task leaks
   its drop until env-drop glue exists.
   *Stage 1b (2026-12-13):* open question 1 decided for explicit
   ownership — `n.spawn_async(fetch(url))` takes a *direct* async
   call only (sema `E2009`, one diagnostic, no cascade; a plain call
   or a pre-spawned handle is rejected) and lowers to the existing
   `NurserySpawn` rvalue, built by the shared `async_closure_local`
   helper; `join_all` collects in spawn order
   (`tests/std/async_nursery.zyl`, all engines). Free async calls
   (returning a handle the caller awaits) remain for the bound-handle
   style. `std::thread::sleep_ms(ms: int)` landed as a compiler
   intrinsic (`SleepMs` rvalue): native/JIT call `zyl_sleep_ms`,
   the interpreter models it as virtual time (no-op); inside a
   stage-1 task it blocks the task's thread
   (`tests/std/sleep.zyl`, all engines). Open question 2 decided:
   millisecond integers, no `Duration` type. Closure-env drops
   landed 2026-12-13 (continue session): `ThreadSpawn`/`NurserySpawn`
   carry `env_drop`, set at lowering when the closure was built in
   the same function from temporaries/already-moved captures; those
   captures are marked moved (creator drops suppressed) and the
   spawn adapter drops them and frees the env at task completion
   (interp mirrors in `run_task`). Reference captures stay
   creator-owned; closures through parameters keep creator drops.
   `tests/std/spawn_env_drop.zyl` pins exactly one drop per capture
   on all engines.
2. **Poll executor (v2).** Executable plan:
   `2026-12-13-async-stage2-poll-executor.md` (MIR state machines,
   interp poll first, then codegen + runtime queue, then channel
   suspend + `select`). When async I/O surface grows (timers,
   async file/network reads), futures lower to MIR state machines:
   suspend points at await expressions, live locals across a suspend
   point move into a heap state struct, and a runtime poll queue
   (thread pool + timer) drives them. The borrow checker treats
   suspend points as loan boundaries: a borrow may not cross an await
   unless it borrows state-owned locals — this is the `Pin` problem
   restated as an analysis, resolved by restructuring errors, never
   annotations. Stage 2 must not change observable semantics vs
   stage 1 (eager scheduling becomes poll-on-schedule, same order
   guarantees under a nursery).

## Cancellation and drops

- Dropping a nursery cancels unfinished tasks at their next await
  point, then joins (today's `Nursery::drop` behavior, extended).
- Dropping a handle without awaiting: same cancel-at-next-await,
  then the nursery joins it at nursery drop. State `Drop`s run at
  cancel time, in scope order at the suspend point.
- A task panic unwinds its own state (drops run), then propagates as
  the nursery child's panic does today.

## Open questions (decide before stage 1 code)

1. Ambient nursery vs explicit parameter: arena blocks are the
   precedent for ambient context, but an async fn called outside any
   nursery needs a rule (implicit current nursery? error?). Lean:
   async fns are called as `n.spawn_async(f(args))` — explicit owner,
   no ambient magic — revisited if that proves noisy in practice.
2. `sleep` surface: `std::time::sleep(dur)` sync-sleeping a thread is
   wrong on a poll executor; stage 1 (thread-backed) can offer the
   honest version directly.
3. Select/join-all combinators: `join_all` exists for nurseries;
   `select` (first-ready) has no deterministic-interp analogue yet
   and is deferred until stage 2.

## Non-goals

- Detached/background spawn of any form.
- `Pin`, lifetime annotations, executor generics in user code.
- Algebraic effect handlers; web/async-std ecosystem compatibility.
