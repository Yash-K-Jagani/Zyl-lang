//! Project operations: manifest discovery, lockfile generation and
//! drift checks, dependency hashing, the local registry/store, and
//! SBOM writing. Dependencies are pinned by content hash; a tampered
//! local copy is rejected by recomputation, never by trust.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use zyl_manifest::{Dependency, Manifest};

/// One pinned dependency in `zyl.lock`.
#[derive(Clone, Debug, PartialEq)]
pub struct LockPackage {
    pub name: String,
    pub version: String,
    pub hash: String,
    /// `registry` or `path:<relative path as written>`.
    pub source: String,
}

/// Find `(project_dir, manifest)` for `zyl.toml` in `dir`.
pub fn load_manifest(dir: &Path) -> Result<(PathBuf, Manifest), String> {
    let path = dir.join("zyl.toml");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let manifest = Manifest::parse(&text).map_err(|error| error.to_string())?;
    Ok((dir.to_path_buf(), manifest))
}

/// The local registry root: `$ZYL_REGISTRY`, else `<project>/.zyl/registry`.
pub fn registry_dir(project_dir: &Path) -> PathBuf {
    match std::env::var_os("ZYL_REGISTRY") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => project_dir.join(".zyl").join("registry"),
    }
}

/// Source directory for a registry dependency version, if present.
pub fn registry_source(project_dir: &Path, name: &str, version: &str) -> Option<PathBuf> {
    let dir = registry_dir(project_dir).join(name).join(version);
    dir.is_dir().then_some(dir)
}

fn tree_has_zyl(dir: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        path.is_dir() && tree_has_zyl(&path) || path.extension().is_some_and(|ext| ext == "zyl")
    })
}

/// Hash one dependency's sources (path tree, vendored copy, or registry).
pub fn dependency_hash(
    project_dir: &Path,
    name: &str,
    dependency: &Dependency,
    offline: bool,
) -> Result<String, String> {
    let vendored = project_dir.join("vendor").join(name);
    if vendored.is_dir() && tree_has_zyl(&vendored) {
        return Ok(zyl_cache::hash_tree(&vendored));
    }
    match dependency {
        Dependency::Path(relative) => {
            let dir = project_dir.join(relative);
            if !dir.is_dir() || !tree_has_zyl(&dir) {
                return Err(format!(
                    "dependency `{name}` has no sources at `{}`",
                    dir.display()
                ));
            }
            Ok(zyl_cache::hash_tree(&dir))
        }
        Dependency::Registry(version) => {
            if offline {
                return Err(format!(
                    "dependency `{name}` is a registry dependency and cannot be fetched offline (vendor it first)"
                ));
            }
            match registry_source(project_dir, name, version) {
                Some(dir) if tree_has_zyl(&dir) => Ok(zyl_cache::hash_tree(&dir)),
                _ => Err(format!(
                    "dependency `{name}@{version}` is not in the local registry (`{}`)",
                    registry_dir(project_dir).display()
                )),
            }
        }
    }
}

fn path_dependency_version(dir: &Path) -> String {
    match std::fs::read_to_string(dir.join("zyl.toml")) {
        Ok(text) => Manifest::parse(&text)
            .map(|manifest| manifest.version)
            .unwrap_or_else(|_| "0.0.0".to_string()),
        Err(_) => "0.0.0".to_string(),
    }
}

/// Build the lock entries for a manifest's direct dependencies, plus
/// every transitive dependency reachable through path dependencies
/// (their manifests are walked recursively, cycle-safe by canonical
/// directory). Transitive *registry* dependencies are pinned from the
/// root project's registry; registry manifests themselves are not
/// walked. Entries are sorted and deduplicated, so the lock text is
/// deterministic.
pub fn generate_lock(
    project_dir: &Path,
    manifest: &Manifest,
    offline: bool,
) -> Result<Vec<LockPackage>, String> {
    let mut packages = Vec::new();
    let mut walk_roots: Vec<(PathBuf, Manifest)> = Vec::new();
    for (name, dependency) in &manifest.dependencies {
        let hash = dependency_hash(project_dir, name, dependency, offline)?;
        let (version, source) = match dependency {
            Dependency::Registry(version) => (version.clone(), "registry".to_string()),
            Dependency::Path(relative) => (
                path_dependency_version(&project_dir.join(relative)),
                format!("path:{}", relative.display()),
            ),
        };
        packages.push(LockPackage {
            name: name.clone(),
            version,
            hash,
            source,
        });
        if let Dependency::Path(relative) = dependency {
            // Walk the tree that will actually be compiled: the vendored
            // copy when present, else the path as written.
            let vendored = project_dir.join("vendor").join(name);
            let effective = if vendored.is_dir() && tree_has_zyl(&vendored) {
                vendored
            } else {
                project_dir.join(relative)
            };
            if let Ok(text) = std::fs::read_to_string(effective.join("zyl.toml"))
                && let Ok(inner) = Manifest::parse(&text)
            {
                walk_roots.push((effective, inner));
            }
        }
    }
    let mut seen_dirs = std::collections::HashSet::new();
    for (dir, inner) in &walk_roots {
        collect_transitive(
            project_dir,
            dir,
            inner,
            offline,
            &mut seen_dirs,
            &mut packages,
        )?;
    }
    packages.sort_by(|a, b| {
        (&a.name, &a.source, &a.version, &a.hash).cmp(&(&b.name, &b.source, &b.version, &b.hash))
    });
    packages.dedup();
    Ok(packages)
}

fn collect_transitive(
    project_dir: &Path,
    dir: &Path,
    manifest: &Manifest,
    offline: bool,
    seen_dirs: &mut std::collections::HashSet<PathBuf>,
    packages: &mut Vec<LockPackage>,
) -> Result<(), String> {
    let key = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !seen_dirs.insert(key) {
        return Ok(());
    }
    for (name, dependency) in &manifest.dependencies {
        match dependency {
            Dependency::Path(relative) => {
                let child_dir = dir.join(relative);
                if !child_dir.is_dir() || !tree_has_zyl(&child_dir) {
                    return Err(format!(
                        "transitive dependency `{name}` has no sources at `{}`",
                        child_dir.display()
                    ));
                }
                let entry = LockPackage {
                    name: name.clone(),
                    version: path_dependency_version(&child_dir),
                    hash: zyl_cache::hash_tree(&child_dir),
                    source: format!("path:{}", relative.display()),
                };
                if !packages.contains(&entry) {
                    packages.push(entry);
                }
                if let Ok(text) = std::fs::read_to_string(child_dir.join("zyl.toml"))
                    && let Ok(inner) = Manifest::parse(&text)
                {
                    collect_transitive(
                        project_dir,
                        &child_dir,
                        &inner,
                        offline,
                        seen_dirs,
                        packages,
                    )?;
                }
            }
            Dependency::Registry(version) => {
                let hash = dependency_hash(
                    project_dir,
                    name,
                    &Dependency::Registry(version.clone()),
                    offline,
                )?;
                let entry = LockPackage {
                    name: name.clone(),
                    version: version.clone(),
                    hash,
                    source: "registry".to_string(),
                };
                if !packages.contains(&entry) {
                    packages.push(entry);
                }
            }
        }
    }
    Ok(())
}

/// Render the canonical `zyl.lock` text (sorted, deterministic).
pub fn render_lock(packages: &[LockPackage]) -> String {
    let mut out =
        String::from("# zyl.lock — generated by `zyl lock`. Do not edit by hand.\nversion = 1\n");
    for package in packages {
        out.push_str(&format!(
            "\n[[package]]\nname = \"{}\"\nversion = \"{}\"\nhash = \"{}\"\nsource = \"{}\"\n",
            package.name, package.version, package.hash, package.source
        ));
    }
    out
}

/// Parse canonical `zyl.lock` text back into packages.
pub fn parse_lock(text: &str) -> Result<Vec<LockPackage>, String> {
    let mut packages = Vec::new();
    let mut current: BTreeMap<String, String> = BTreeMap::new();
    let mut flush = |current: &mut BTreeMap<String, String>| {
        if !current.contains_key("name") {
            current.clear();
            return;
        }
        let mut take = |key: &str| current.remove(key).unwrap_or_default();
        packages.push(LockPackage {
            name: take("name"),
            version: take("version"),
            hash: take("hash"),
            source: take("source"),
        });
    };
    for line in text.lines() {
        let line = line.trim();
        if line == "[[package]]" {
            flush(&mut current);
        } else if let Some((key, value)) = line.split_once('=') {
            let value = value.trim().trim_matches('"');
            current.insert(key.trim().to_string(), value.to_string());
        }
    }
    flush(&mut current);
    Ok(packages)
}

/// Regenerate the lock in memory and compare with the file on disk.
/// `Ok(())` when identical; otherwise the first drift found.
pub fn lock_check(project_dir: &Path, manifest: &Manifest) -> Result<(), String> {
    let expected = generate_lock(project_dir, manifest, false)?;
    let lock_path = project_dir.join("zyl.lock");
    let text = std::fs::read_to_string(&lock_path)
        .map_err(|error| format!("cannot read `{}`: {error}", lock_path.display()))?;
    let actual = parse_lock(&text)?;
    if actual == expected {
        return Ok(());
    }
    // Compare as multisets keyed by (name, source): a name can now
    // appear more than once (direct + transitive pins).
    let mut actual_sorted = actual.clone();
    actual_sorted.sort_by(|a, b| {
        (&a.name, &a.source, &a.version, &a.hash).cmp(&(&b.name, &b.source, &b.version, &b.hash))
    });
    if actual_sorted == expected {
        return Ok(());
    }
    let mut keys: Vec<(&str, &str)> = expected
        .iter()
        .map(|p| (p.name.as_str(), p.source.as_str()))
        .collect();
    keys.extend(actual.iter().map(|p| (p.name.as_str(), p.source.as_str())));
    keys.sort();
    keys.dedup();
    for (name, source) in keys {
        let want = expected
            .iter()
            .find(|package| package.name == name && package.source == source);
        let got = actual
            .iter()
            .find(|package| package.name == name && package.source == source);
        if want != got {
            return Err(format!(
                "zyl.lock has drifted for `{name}` ({source}) (run `zyl lock` to regenerate)"
            ));
        }
    }
    Err("zyl.lock has drifted (run `zyl lock` to regenerate)".to_string())
}

/// Write `zyl.sbom.json` for the project (deterministic key order).
pub fn write_sbom(project_dir: &Path, manifest: &Manifest) -> Result<PathBuf, String> {
    let packages = generate_lock(project_dir, manifest, false)?;
    let quote = zyl_common::json::quote;
    let mut dependencies = String::new();
    for (index, package) in packages.iter().enumerate() {
        if index > 0 {
            dependencies.push(',');
        }
        dependencies.push_str(&format!(
            "{{\"name\":{},\"version\":{},\"hash\":{},\"source\":{}}}",
            quote(&package.name),
            quote(&package.version),
            quote(&package.hash),
            quote(&package.source)
        ));
    }
    let mut inputs: BTreeMap<String, String> = BTreeMap::new();
    let src = project_dir.join("src");
    if src.is_dir() {
        inputs.insert("src".to_string(), zyl_cache::hash_tree(&src));
    }
    if let Ok(text) = std::fs::read_to_string(project_dir.join("zyl.toml")) {
        inputs.insert(
            "zyl.toml".to_string(),
            zyl_cache::hash_bytes(text.as_bytes()),
        );
    }
    let mut input_text = String::new();
    for (index, (name, hash)) in inputs.iter().enumerate() {
        if index > 0 {
            input_text.push(',');
        }
        input_text.push_str(&format!("{}:{}", quote(name), quote(hash)));
    }
    let body = format!(
        "{{\"schema\":1,\"package\":{{\"name\":{},\"version\":{},\"edition\":{}}},\"compiler\":{},\"dependencies\":[{}],\"inputs\":{{{}}}}}\n",
        quote(&manifest.name),
        quote(&manifest.version),
        quote(&manifest.edition),
        quote(zyl_driver_version()),
        dependencies,
        input_text
    );
    let path = project_dir.join("zyl.sbom.json");
    std::fs::write(&path, body).map_err(|error| format!("cannot write SBOM: {error}"))?;
    Ok(path)
}

fn zyl_driver_version() -> &'static str {
    // Workspace version, kept in sync by the release process (doctor).
    crate::doctor::ZYL_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn write_manifest(dir: &Path, name: &str, deps: &str) {
        std::fs::create_dir_all(dir).unwrap();
        let text =
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n\n[dependencies]\n{deps}");
        std::fs::write(dir.join("zyl.toml"), text).unwrap();
        std::fs::write(dir.join("lib.zyl"), "pub fn value() -> int { 1 }\n").unwrap();
    }

    #[test]
    fn transitive_path_dependencies_are_locked_and_drift_checked() {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("zyl-lock-test-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // root -> mid (path) -> leaf (path)
        write_manifest(&root.join("leaf"), "leaf", "");
        write_manifest(&root.join("mid"), "mid", "leaf = { path = \"../leaf\" }\n");
        write_manifest(&root.join("app"), "app", "mid = { path = \"../mid\" }\n");
        let app = root.join("app");
        let manifest = load_manifest(&app).unwrap().1;
        let packages = generate_lock(&app, &manifest, false).unwrap();
        let names: Vec<&str> = packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["leaf", "mid"], "lock entries: {packages:?}");
        std::fs::write(app.join("zyl.lock"), render_lock(&packages)).unwrap();
        lock_check(&app, &manifest).unwrap();
        // Drift in the transitive leaf alone is caught and named.
        std::fs::write(root.join("leaf/lib.zyl"), "pub fn value() -> int { 2 }\n").unwrap();
        let drift = lock_check(&app, &manifest).unwrap_err();
        assert!(drift.contains("leaf"), "{drift}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
