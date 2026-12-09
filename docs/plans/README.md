# Plans

A plan in this directory is the source of truth for one slice of work. It says what to build, in what order, with a checkbox per step and an acceptance command per gate.

**Do not start a later phase before the current phase's gate passes.** A phase is revised at its start, never rewritten from scratch: re-read the code as it exists that day, keep the outcome and the gate, update the task detail.

## The 1.0 plan set

This is the active set. It is one master index plus thirteen phase files:

```text
2026-12-09-zyl-1.0-master-plan.md      <- the index
2026-12-09-phase-01-foundation.md
2026-12-09-phase-02-frontend.md
2026-12-09-phase-03-semantics.md
2026-12-09-phase-04-execution.md
2026-12-09-phase-05-ownership.md
2026-12-09-phase-06-generics.md
2026-12-09-phase-07-unsafe-ffi.md
2026-12-09-phase-08-contracts.md
2026-12-09-phase-09-stdlib.md
2026-12-09-phase-10-tooling.md
2026-12-09-phase-11-packages.md
2026-12-09-phase-12-concurrency.md
2026-12-09-phase-13-release.md
```

The design these plans implement is [`../DESIGN.md`](../DESIGN.md) v1.0. The design is the identity authority; a plan may not contradict it. If a plan needs to change the design, that is a design revision first.

## Detail falls off with distance, deliberately

- **Phases 1–3** are executable to the task: files, interfaces, tests, commands.
- **Phases 4–8** name deliverables, interfaces and gates.
- **Phases 9–13** name outcomes and gates.

Detail falls off because a task list written today for a phase that starts in a year is fiction. The outcome and the gate are the contract; the task list is re-derived at phase start.

## A plan is not done until its gate passes

Every phase file has one **Gate** section with copyable commands and expected output. A phase with an open exception cannot be marked complete. An exception is a dated entry naming the gate, the reason, the owner, and when it will be re-run. Silent slips are not permitted.

## Reading order for a new contributor

1. [`../DESIGN.md`](../DESIGN.md) — what the language is.
2. [`../DIAGNOSTICS.md`](../DIAGNOSTICS.md) — the diagnostic contract every phase renders through.
3. [`2026-12-09-zyl-1.0-master-plan.md`](2026-12-09-zyl-1.0-master-plan.md) — the phase spine, global constraints, gate protocol.
4. The phase file for the work in front of you.
