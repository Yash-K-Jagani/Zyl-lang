# 1.1 stage 2 — Poll executor (implementation plan)

**Status:** planned 2026-12-13, not started. Stage 1 (thread-backed,
`2026-12-13-async-effects.md`) is landed and observable-complete for
the current surface. This plan is the executable form of stage 2
from that design: same surface, same observable semantics, tasks
suspend instead of blocking threads.

**Non-negotiable invariant:** stage 2 must not change observable
semantics vs stage 1. Every increment below gates on the existing
async fixtures (`async`, `async_nursery`, `sleep`, `spawn_env_drop`,
`sync`) agreeing byte-for-byte across interp/JIT/native, plus
`--workers=1` vs `--workers=4` interp determinism.

## Where stage 1 stands (facts this plan builds on)

- Async calls lower to a synthetic closure (`async_closure_local`
  in `crates/zyl-mir/src/lower.rs`): parameters become captures,
  body is the async fn's own. Spawn forms: `ThreadSpawn` (free
  handle, `.await` = `ThreadJoin`) and `NurserySpawn`
  (`join_all` collects). Both carry `env_drop` (adapter drops env
  captures + frees env at completion).
- Suspend-capable operations today: `ThreadJoin` (nested awaits),
  `SleepMs` (blocks the task thread), `ChanRecv` (blocks).
- Interp scheduler: cooperative, spawn-order batches
  (`run_pending`/`run_task` in `crates/zyl-interp/src/eval.rs`),
  deterministic at any `--workers`.
- Runtime: thread-per-spawn (`zyl_thread_spawn`/`zyl_thread_join`),
  blocking channels (mutex + condvar), `zyl_sleep_ms` blocks.

## Design

### State machines at MIR level

A post-lowering pass in `zyl-mir` (same hook point as
`elide_proven_overflow`, end of `lower_checked_inner`) rewrites
each synthetic async closure function `F` into a poll function:

- **Suspend points**: `ThreadJoin`, `SleepMs`, `ChanRecv` rvalues
  whose result is used afterwards. (First increment may restrict
  to `ThreadJoin` + `SleepMs`.)
- **Segments**: `F`'s blocks split at suspend points. Segment 0
  runs from entry; segment *k* resumes after suspend point *k*.
- **State struct**: heap struct holding the env captures plus
  every local live across a suspend point (liveness computed over
  `F`'s blocks). Locals are stored to / loaded from state fields
  at segment boundaries; within a segment they stay in ordinary
  locals (codegen allocas become state field accesses only at
  boundaries).
- **Poll contract**: `poll(state: *mut State) -> u8` — 0 =
  Pending (suspended at a new point; discriminant in state),
  1 = Ready (result in state's result slot). The discriminant
  selects the resume segment.
- **Env-drop contract preserved**: Ready path runs the same
  capture drops the stage-1 adapter runs today (now at the final
  segment's end, in `poll_round` completion handling — see
  runtime below), then frees the state allocation.

### Borrow checker loan boundaries

A borrow (local `Ref` place derivation) whose lending local is
live across a suspend point is rejected at borrow-check time with
a restructuring diagnostic (split the borrow / take ownership /
pass an index — never an annotation, per the lifetime policy).
Borrows of state-owned locals (captures and cross-suspend locals,
address-stable inside the heap state struct) are permitted.
`zyl-borrow` gains the suspend-point set from the transform;
stage 2a restricts this to *diagnosing* the shapes the transform
cannot yet handle, so no existing fixture changes.

### Runtime poll queue

- `zyl_poll_spawn(poll_fn, state) -> handle`: registers the task
  with the executor (thread pool + timer wheel for `SleepMs`
  deadlines). Handles keep today's join shape: `zyl_thread_join`
  waits for Ready and returns the result pointer.
- Channels gain `try_recv` + a waker list: `ChanRecv` in poll
  returns Pending and registers the task's waker; `ChanSend`
  wakes one waiter. Blocking `recv` outside tasks keeps today's
  condvar path.
- `SleepMs` in poll: store deadline in state, return Pending;
  timer wheel wakes at expiry. Interp: virtual clock advances to
  the nearest deadline (deterministic; no wall time reads).
- Cancellation: nursery cancel sets the flag; poll checks it at
  segment entry and unwinds (drops run), matching stage-1
  cancel-at-next-await semantics in observable drops.

### `select` (deferred open question 3)

First-ready over nursery handles. Deterministic-interp rule:
poll rounds run in spawn order; the winner is the first handle
found Ready in the round it completes (ties by spawn order).
Native uses wakers under the same rule (wake order = completion
order; simultaneous completions resolve by spawn order at join).
`select` ships only with 2c, after the poll queue exists.

## Staging

### 2a — MIR transform + interp poll (no native change)

*Increment 2a-ii landed 2026-12-13 (continue session): MIR
state-machine transform.* `zyl_mir::poll_transform` rewrites async
clones with suspend sites into poll functions (heap state ADT:
captures, discriminant, result, sleep deadline, live-across
locals; check/first-entry probe blocks per suspend point;
`TryJoin`/`TryRecv`/`NowMs` probe rvalues; `Program::poll_infos`
layout metadata). The driver applies it to the interpreter's
program copy only — codegen never sees probes (its arms emit
constants). Interp executes poll tasks by calling the poll fn
with the heap state; PC-resident suspension (2a-i) remains for
untransformed programs using `Interpreter::new` directly.
Two transform bugs were caught by fixtures and fixed: check-block
loads must not run on first entry (separate probe-only blocks),
and piece-start loads were removed (resume loads live in the
check block; first-pass locals are fresh). Remaining: 2b
(codegen poll + runtime queue), 2c (channel suspend native +
`select`).

*Increment 2a-i landed 2026-12-13 (continue session): interp
PC-resident poll execution (no MIR transform yet).* Async tasks
suspend at `SleepMs` (virtual clock), `ThreadJoin` (inner not
ready), and `ChanRecv` (empty open channel) with locals+PC parked
in `TaskState`; the scheduler steps poll rounds in spawn order,
advancing the virtual clock to the nearest deadline when nothing
can run. Observable semantics preserved: the full async fixture
set agrees, `--workers=1`/`4` traces identical, and the new
`async_poll.zyl` fixture (consumer suspends on recv until a
sleeping producer sends) agrees on all engines. The MIR
state-machine transform (needed for codegen poll in 2b) remains:
2a-ii. One divergence found and fixed during 2a-i: a channel wait
must advance the virtual clock past other tasks' sleeps before
forcing the pre-poll `None` resume.

*Step 0 landed 2026-12-13 (continue session): analysis only.*
`zyl_mir::analyze_suspends` (`crates/zyl-mir/src/suspend.rs`)
finds suspend sites (`ThreadJoin`/`SleepMs`/`ChanRecv`) in
synthetic async closures (symbols containing `.$async`), the
locals live across each (backward liveness, live-in at the site),
and the `ClosureCap` slots read. Pinned by
`crates/zyl-mir/tests/suspend.rs`. No transform, no execution
change yet.

- State-machine pass rewrites async closures; interp executes
  poll functions via the existing batch scheduler (tasks step
  once per round instead of running to completion).
- `SleepMs` suspends on the virtual clock; `ThreadJoin` on a
  not-ready inner task suspends instead of recursing.
- Borrow checker diagnoses cross-suspend borrows of stack locals.
- **Gate:** async fixture set agrees on interp (incl.
  `--workers=1` vs `4`); `cargo test --workspace` green; MIR text
  dumps for `async.zyl` show segment structure.
- Native/JIT still run stage-1 lowering in this increment
  (transform gated to interp execution), so there is no user-
  visible change.

### 2b — Codegen poll + runtime queue

*Increment 2b-ii landed 2026-12-13 (continue session): shared
runtime poll queue.* `zyl_poll_spawn` now enqueues onto a
process-wide executor (worker pool `min(8, parallelism)`, deadline
timer heap fed by each state's deadline field, 1ms floor cadence
for channel waits). Sleeping tasks hold no thread; 32 concurrent
sleepers complete via `tests/std/async_many.zyl` on all engines.
Thread handles are tagged boxes with done flags (join waits on
the flag for poll tasks). Remaining: 2c (`select`, channel waker
wakeups replacing the 1ms scan cadence).

*Increment 2b-i landed 2026-12-13 (continue session): native/JIT
poll execution.* The transform now applies in `load_and_lower`
for every engine. Codegen spawns poll tasks via `zyl_poll_spawn`
(heap state from env captures, result slot, per-state drop glue
for env-owned captures); the runtime runs a thread-per-task poll
loop (1ms backoff) that copies the result out and runs drop glue
before setting the done flag. `TryJoin`/`TryRecv`/`NowMs` have
real codegen (tagged thread handles, `zyl_chan_ready`,
`zyl_now_ms`); sleep segments execute as unit constants past
their deadlines. The poll state parameter is a reference type —
a by-value aggregate param silently lost every store (caught in
LLVM IR; result read as 0 and sleep deadlines never persisted).
Remaining 2b-ii: shared poll queue/worker pool (thread-per-task
poll loops still occupy a thread per sleeping task), then 2c.

- Codegen emits poll functions (state struct = env allocation);
  `ThreadSpawn`/`NurserySpawn` call `zyl_poll_spawn`.
- `SleepMs` no longer blocks a thread (timer wheel); thread
  starvation probe: more sleeping tasks than pool threads all
  complete (new fixture, timing-insensitive output).
- **Gate:** full fixture set agrees on all three engines;
  starvation probe passes; bench suite unchanged (no async in
  the twelve programs — any movement is a regression signal).

### 2c — Channel suspend + `select`

- `ChanRecv` suspends with waker registration; `send` wakes.
- `Nursery::select` (first-ready, spawn-order tie-break) and
  `JoinHandle::try_join` if the surface needs it.
- **Gate:** new async channel/select fixtures agree on all
  engines; deterministic-interp trace test at `--workers=1`/`4`.

## Risks / open decisions to settle at 2a start

1. Liveness precision vs simplicity: conservative "all locals
   assigned before a suspend and used after" first; exact
   liveness only if state sizes regress fixtures.
2. Whether `poll` returns Ready result by value or result slot
   (stage-1 adapter uses a heap slot; keep the slot).
3. Panic inside a segment: stage 1 exits the process natively;
   poll must preserve "drops run innermost-first" for interp and
   not resurrect cross-thread unwind. Decide: state-machine
   panic = current behavior (process exit native / Panic interp
   with frame drops incl. state-resident locals).
4. Async trait methods stay `E2009` until `dyn` dispatch can
   carry a poll fn per impl — out of stage 2 scope unless 2c
   uncovers a cheap shape.

## Non-goals

- Laziness (poll-on-first-await), detached tasks, executor
  generics in user code, `Pin`/annotations, algebraic effects.
- Changing stage-1 observable semantics anywhere.
