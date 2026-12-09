# Phase 11 — Packages

**Goal:** Make a Zyl project reproducible, inspectable, and safe to fetch.

**Outcome:** `zyl.toml` and `zyl.lock`, a content-addressed cache, a local store, a minimal registry with signed packages, an SBOM, and byte-identical rebuilds.

**Time:** ~6 weeks.
**Depends on:** Phase 10 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §11, §18.8, §18.10.

## Deliverables

- [ ] Manifest: name, version, edition, dependencies, capabilities. No build scripts, no install hooks.
- [ ] Lockfile pins every transitive dependency by content hash; `zyl lock --check` fails on drift.
- [ ] Cache key covers source bytes, flags, compiler version, target, runtime, and dependency hashes. `zyl cache verify` recomputes it.
- [ ] Local store is content-addressed; a tampered tarball is rejected by hash, not by trust.
- [ ] `zyl add`, `zyl remove`, `zyl tree`, `zyl why`, `zyl outdated`, `zyl vendor`, `zyl audit`.
- [ ] Registry: signed index, immutable versions, yank, no deletion.
- [ ] SBOM per build; provenance recorded as compiler version, input hashes, and the level at which obligations were discharged.
- [ ] `--offline` and `--locked` modes for CI.

## Gate

```console
$ zyl new demo && cd demo
$ zyl add text@1.2
$ zyl build
$ sha256sum demo
$ cp -r . ../demo2 && cd ../demo2 && zyl build
$ sha256sum demo        # identical bytes
$ zyl audit             # no advisories, SBOM written
$ zyl lock --check      # clean
```

## Risks

- **Registry before the language is stable.** The local manifest and lock are the product; the hosted registry is cut first.
- **Cache poisoning.** The cache is never trusted across machines; `verify` recomputes.
- **Build scripts sneaking in.** A `build` key in the manifest is a parse error.
