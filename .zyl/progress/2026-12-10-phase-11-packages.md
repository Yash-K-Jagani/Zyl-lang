# Phase 11 progress — packages

**Started:** 2026-12-10 (after Phase 10)

## Done — manifest, lockfile, local registry/store

- `zyl-manifest`: `zyl.toml` subset parser (`[package]` name/version/
  edition/capabilities, `[dependencies]` registry versions and
  `{ path = ... }` tables). A `build` key is a parse error — no
  build scripts, no install hooks.
- `zyl new <name>`: creates `zyl.toml` + `src/main.zyl` (hello program).
- `zyl lock` writes a deterministic `zyl.lock` pinning every direct
  dependency by content hash (FNV-1a over sorted `.zyl` files);
  `zyl lock --check` regenerates and fails on any drift — verified
  against tampered registry and vendored copies.
- `zyl add <name@version|name@path>` / `zyl remove <name>`: resolve
  first (missing sources refuse before the manifest changes), then
  update manifest + lock.
- Local registry: `$ZYL_REGISTRY/<name>/<version>/` trees (default
  `<project>/.zyl/registry`). No hosted registry or signing in 1.0
  (the plan cuts it first); integrity is by content hash.
- `zyl tree` / `zyl why <name>`: direct deps plus transitive path
  dependencies (cycle-guarded).
- `zyl outdated`: compares registry deps with versions present in
  the local registry.
- `zyl vendor`: copies dependency trees into `vendor/<name>/`;
  hashing prefers the vendored copy, so later registry edits do not
  silently change builds (and vendored edits drift the lock).
- `zyl audit`: lock tamper check + writes deterministic
  `zyl.sbom.json` (package, compiler version, dependency hashes,
  input hashes). No advisory feed exists yet; audit reports none.
- `zyl cache verify`: recomputes the cache key (source hash, flags,
  compiler version, target, runtime version, dependency hashes via
  `zyl-cache`) and compares with `.zyl/cache/expected_key`.
- `zyl build --locked` refuses on lock drift; `--offline` refuses
  unvendored registry deps. Successful project builds write the SBOM.
- Reproducible links: the linker invocation pins
  `SOURCE_DATE_EPOCH=0` (unless the user set it), making native
  binaries byte-identical across rebuilds and directories —
  verified with SHA-256 over a copied project.

## Exceptions (recorded)

- Dependency sources are hashed/pinned/vendored but not yet wired
  into compilation: builds compile the project's own `src/`.
  Module wiring for path/registry deps is the remaining Phase 11
  work item.
- Lockfile pins direct dependencies; transitive path dependencies
  appear in `tree`/`why` but are not separately locked.
- Registry signing/hosting and advisories are cut for 1.0 (local
  registry directory only, per the plan's risk note).
