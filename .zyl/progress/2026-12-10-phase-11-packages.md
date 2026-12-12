# Phase 11 progress — packages

**Started:** 2026-12-10 (after Phase 10)
**Status:** complete — commit `0f55b8e` plus registry/dep-loading work (`e61c697`); Windows + Linux gates green 2026-12-12.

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

## Exceptions (final status 2026-12-12)

- **Dependency source loading — closed 2026-12-11.**
  `zyl-sema` reads the manifest and loads path/vendor/registry
  dependencies as top-level modules (`crate::<dep>::item`, vendor →
  path → registry order); `crate::text::shout() + 41 == 42` verified.
- **Transitive path dependencies — accepted limit.** `zyl.lock` pins
  every direct dependency; `zyl tree`/`zyl why` show transitive path
  edges. A path dependency is the user's own source tree, so there is
  no registry version to pin separately.
- **Registry signing/hosting — closed 2026-12-11.** `zyl registry
  publish/serve/yank/list/rotate` signs per-version indexes and serves
  them over std-only HTTP/1.1 with Bearer auth, mirror fallback, and
  key rotation; `zyl add name@version` verifies the index signature
  and every file hash. Plain HTTP is intentional (signatures carry
  trust; TLS belongs to a reverse proxy).
- **Advisory feed — accepted limit.** `zyl audit` verifies lock hashes
  and writes an SBOM but consults no advisory service; a
  self-contained toolchain has no network advisory source.
