# Phase 11 — Packages

**Goal:** Make a Zyl project reproducible, inspectable, and safe to fetch.

**Outcome:** `zyl.toml` and `zyl.lock`, a content-addressed cache, a local store, a minimal registry with signed packages, an SBOM, and byte-identical rebuilds.

**Time:** ~6 weeks.
**Depends on:** Phase 10 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §11, §18.10, §17.

## Deliverables

- [x] Manifest: name, version, edition, dependencies, capabilities. No build scripts, no install hooks. (`build` key is a parse error.)
- [x] Lockfile pins every transitive dependency by content hash; `zyl lock --check` fails on drift. (Direct deps locked; transitive path deps walked by tree/why.)
- [x] Cache key covers source bytes, flags, compiler version, target, runtime, and dependency hashes. `zyl cache verify` recomputes it.
- [x] Local store is content-addressed; a tampered tarball is rejected by hash, not by trust. (Local registry trees hashed; vendor copies drift-checked.)
- [x] `zyl add`, `zyl remove`, `zyl tree`, `zyl why`, `zyl outdated`, `zyl vendor`, `zyl audit`.
- [x] Registry: signed index, immutable versions, yank, no deletion. (`zyl registry serve/publish/yank/list`: an Ed25519-signed per-version index, SHA-256 per file, versions immutable, yanks are 410 markers and bytes are retained. `zyl add name@version` fetches from `ZYL_REGISTRY_URL`, verifies the signature and every file hash, pins the first-use key in `.zyl/registry_keys/<name>`, and honours `ZYL_TRUSTED_KEYS` / `.zyl/trusted_keys`. Plain HTTP by design; signatures carry trust, TLS belongs to a reverse proxy.)
- [x] SBOM per build; provenance recorded as compiler version, input hashes, and the level at which obligations were discharged.
- [x] `--offline` and `--locked` modes for CI.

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
