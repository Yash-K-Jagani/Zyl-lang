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

/// One entry in an advisory feed: a known-bad version range for a
/// package. Feed document: a JSON array of objects (or JSON Lines,
/// one object per line) with string fields `id`, `package`,
/// `affected`, `severity`, `summary`.
#[derive(Clone, Debug, PartialEq)]
pub struct Advisory {
    pub id: String,
    pub package: String,
    /// Comma-separated comparators over dotted-numeric versions, e.g.
    /// `>=1.0.0,<1.2.0`; a bare version means exactly that version.
    pub affected: String,
    pub severity: String,
    pub summary: String,
}

/// Parse an advisory feed document (JSON array or JSON Lines).
pub fn parse_advisories(text: &str) -> Result<Vec<Advisory>, String> {
    let trimmed = text.trim();
    let values = if trimmed.starts_with('[') {
        match parse_json(text)? {
            Json::Arr(items) => items,
            _ => return Err("advisory feed must be a JSON array or JSON Lines".to_string()),
        }
    } else {
        let mut items = Vec::new();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            items.push(parse_json(line)?);
        }
        items
    };
    let mut out = Vec::new();
    for value in &values {
        let Json::Obj(fields) = value else {
            return Err("advisory entries must be JSON objects".to_string());
        };
        let get = |key: &str| -> Option<String> {
            fields
                .iter()
                .find(|(k, _)| k == key)
                .and_then(|(_, v)| match v {
                    Json::Str(s) => Some(s.clone()),
                    _ => None,
                })
        };
        let required = |key: &str| -> Result<String, String> {
            get(key).ok_or_else(|| format!("advisory is missing string field `{key}`"))
        };
        out.push(Advisory {
            id: required("id")?,
            package: required("package")?,
            affected: required("affected")?,
            severity: get("severity").unwrap_or_else(|| "unknown".to_string()),
            summary: get("summary").unwrap_or_default(),
        });
    }
    Ok(out)
}

/// Load advisories from the configured sources: `ZYL_ADVISORIES`
/// (local file path) and/or `ZYL_ADVISORY_URL` (http/https document),
/// merged. When `ZYL_ADVISORY_SHA256` is set, each source document's
/// SHA-256 must match the pin. No source configured → empty vec.
pub fn load_advisories() -> Result<Vec<Advisory>, String> {
    fn check_pin(bytes: &[u8]) -> Result<(), String> {
        match std::env::var("ZYL_ADVISORY_SHA256") {
            Ok(pin) if !pin.trim().is_empty() => {
                let actual = zyl_cache::hash_bytes(bytes);
                if actual.eq_ignore_ascii_case(pin.trim()) {
                    Ok(())
                } else {
                    Err(format!(
                        "advisory feed SHA-256 {actual} does not match the ZYL_ADVISORY_SHA256 pin"
                    ))
                }
            }
            _ => Ok(()),
        }
    }
    let mut out = Vec::new();
    if let Ok(path) = std::env::var("ZYL_ADVISORIES")
        && !path.trim().is_empty()
    {
        let bytes =
            std::fs::read(&path).map_err(|e| format!("cannot read advisory feed `{path}`: {e}"))?;
        check_pin(&bytes)?;
        out.extend(parse_advisories(&String::from_utf8_lossy(&bytes))?);
    }
    if let Ok(url) = std::env::var("ZYL_ADVISORY_URL")
        && !url.trim().is_empty()
    {
        let bytes = crate::registry::fetch(url.trim())?;
        check_pin(&bytes)?;
        out.extend(parse_advisories(&String::from_utf8_lossy(&bytes))?);
    }
    Ok(out)
}

/// Compare dotted-numeric versions segment by segment (missing
/// segments are zero); anything non-numeric falls back to string order.
pub fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn key(v: &str) -> Option<Vec<u64>> {
        let mut out = Vec::new();
        for segment in v.split('.') {
            if segment.is_empty() || !segment.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            out.push(segment.parse().ok()?);
        }
        Some(out)
    }
    match (key(a), key(b)) {
        (Some(mut ka), Some(mut kb)) => {
            let len = ka.len().max(kb.len());
            ka.resize(len, 0);
            kb.resize(len, 0);
            ka.cmp(&kb)
        }
        _ => a.cmp(b),
    }
}

/// Whether `version` satisfies every comparator in an `affected`
/// range (`>=1.0.0,<1.2.0`; bare version = exact).
pub fn affected_matches(range: &str, version: &str) -> Result<bool, String> {
    use CmpOp::*;
    use std::cmp::Ordering::*;
    for part in range.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("empty comparator in affected range `{range}`"));
        }
        let (op, target) = if let Some(t) = part.strip_prefix(">=") {
            (Ge, t.trim())
        } else if let Some(t) = part.strip_prefix("<=") {
            (Le, t.trim())
        } else if let Some(t) = part.strip_prefix("!=") {
            (Ne, t.trim())
        } else if let Some(t) = part.strip_prefix('>') {
            (Gt, t.trim())
        } else if let Some(t) = part.strip_prefix('<') {
            (Lt, t.trim())
        } else if let Some(t) = part.strip_prefix('=') {
            (Eq, t.trim())
        } else {
            (Eq, part)
        };
        let cmp = version_cmp(version, target);
        let ok = match op {
            Ge => cmp != Less,
            Le => cmp != Greater,
            Gt => cmp == Greater,
            Lt => cmp == Less,
            Eq => cmp == Equal,
            Ne => cmp != Equal,
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Copy, PartialEq)]
enum CmpOp {
    Ge,
    Le,
    Gt,
    Lt,
    Eq,
    Ne,
}

/// Locked packages matched by at least one advisory, paired with the
/// advisories that affect them (advisory order preserved).
pub fn audit_matches(
    packages: &[LockPackage],
    advisories: &[Advisory],
) -> Result<Vec<(Advisory, LockPackage)>, String> {
    let mut out = Vec::new();
    for advisory in advisories {
        for package in packages {
            if package.name == advisory.package
                && affected_matches(&advisory.affected, &package.version)?
            {
                out.push((advisory.clone(), package.clone()));
            }
        }
    }
    Ok(out)
}

enum Json {
    Str(String),
    #[allow(dead_code)]
    Num(String),
    #[allow(dead_code)]
    Bool(bool),
    #[allow(dead_code)]
    Null,
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

fn parse_json(text: &str) -> Result<Json, String> {
    struct Parser {
        chars: Vec<char>,
        pos: usize,
    }
    impl Parser {
        fn skip_ws(&mut self) {
            while self.pos < self.chars.len() && self.chars[self.pos].is_whitespace() {
                self.pos += 1;
            }
        }
        fn peek(&mut self) -> Result<char, String> {
            self.skip_ws();
            self.chars
                .get(self.pos)
                .copied()
                .ok_or_else(|| "unexpected end of JSON".to_string())
        }
        fn value(&mut self) -> Result<Json, String> {
            match self.peek()? {
                '{' => {
                    self.pos += 1;
                    let mut fields = Vec::new();
                    if self.peek()? == '}' {
                        self.pos += 1;
                        return Ok(Json::Obj(fields));
                    }
                    loop {
                        let Json::Str(key) = self.value()? else {
                            return Err("object key must be a string".to_string());
                        };
                        self.skip_ws();
                        if self.chars.get(self.pos) != Some(&':') {
                            return Err("expected `:` in JSON object".to_string());
                        }
                        self.pos += 1;
                        let value = self.value()?;
                        fields.push((key, value));
                        match self.peek()? {
                            ',' => {
                                self.pos += 1;
                            }
                            '}' => {
                                self.pos += 1;
                                break;
                            }
                            other => return Err(format!("expected `,` or `}}`, found `{other}`")),
                        }
                    }
                    Ok(Json::Obj(fields))
                }
                '[' => {
                    self.pos += 1;
                    let mut items = Vec::new();
                    if self.peek()? == ']' {
                        self.pos += 1;
                        return Ok(Json::Arr(items));
                    }
                    loop {
                        items.push(self.value()?);
                        match self.peek()? {
                            ',' => {
                                self.pos += 1;
                            }
                            ']' => {
                                self.pos += 1;
                                break;
                            }
                            other => return Err(format!("expected `,` or `]`, found `{other}`")),
                        }
                    }
                    Ok(Json::Arr(items))
                }
                '"' => Ok(Json::Str(self.string()?)),
                't' => {
                    self.literal("true")?;
                    Ok(Json::Bool(true))
                }
                'f' => {
                    self.literal("false")?;
                    Ok(Json::Bool(false))
                }
                'n' => {
                    self.literal("null")?;
                    Ok(Json::Null)
                }
                c if c == '-' || c.is_ascii_digit() => {
                    let start = self.pos;
                    while self.pos < self.chars.len()
                        && (self.chars[self.pos].is_ascii_digit()
                            || matches!(self.chars[self.pos], '-' | '+' | '.' | 'e' | 'E'))
                    {
                        self.pos += 1;
                    }
                    Ok(Json::Num(self.chars[start..self.pos].iter().collect()))
                }
                other => Err(format!("unexpected character `{other}` in JSON")),
            }
        }
        fn literal(&mut self, expected: &str) -> Result<(), String> {
            for c in expected.chars() {
                if self.chars.get(self.pos) != Some(&c) {
                    return Err(format!("expected `{expected}` in JSON"));
                }
                self.pos += 1;
            }
            Ok(())
        }
        fn string(&mut self) -> Result<String, String> {
            // At the opening quote.
            self.pos += 1;
            let mut out = String::new();
            loop {
                let c = self
                    .chars
                    .get(self.pos)
                    .copied()
                    .ok_or_else(|| "unterminated JSON string".to_string())?;
                self.pos += 1;
                match c {
                    '"' => return Ok(out),
                    '\\' => {
                        let esc = self
                            .chars
                            .get(self.pos)
                            .copied()
                            .ok_or_else(|| "unterminated JSON escape".to_string())?;
                        self.pos += 1;
                        match esc {
                            '"' => out.push('"'),
                            '\\' => out.push('\\'),
                            '/' => out.push('/'),
                            'n' => out.push('\n'),
                            't' => out.push('\t'),
                            'r' => out.push('\r'),
                            'b' => out.push('\u{8}'),
                            'f' => out.push('\u{c}'),
                            'u' => {
                                let hex: String =
                                    self.chars[self.pos..self.pos + 4].iter().collect();
                                if hex.len() < 4 {
                                    return Err("bad \\u escape".to_string());
                                }
                                self.pos += 4;
                                let mut code = u32::from_str_radix(&hex, 16)
                                    .map_err(|_| "bad \\u escape".to_string())?;
                                if (0xd800..0xdc00).contains(&code) {
                                    // Surrogate pair: combine if present.
                                    if self.chars.get(self.pos) == Some(&'\\')
                                        && self.chars.get(self.pos + 1) == Some(&'u')
                                    {
                                        let hex2: String =
                                            self.chars[self.pos + 2..self.pos + 6].iter().collect();
                                        if let Ok(low) = u32::from_str_radix(&hex2, 16)
                                            && (0xdc00..0xe000).contains(&low)
                                        {
                                            code =
                                                0x10000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                                            self.pos += 6;
                                        }
                                    }
                                }
                                out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                            }
                            other => return Err(format!("bad JSON escape `\\{other}`")),
                        }
                    }
                    _ => out.push(c),
                }
            }
        }
    }
    let mut parser = Parser {
        chars: text.chars().collect(),
        pos: 0,
    };
    let value = parser.value()?;
    parser.skip_ws();
    if parser.pos != parser.chars.len() {
        return Err("trailing content after JSON value".to_string());
    }
    Ok(value)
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

    #[test]
    fn advisory_feed_parses_and_matches() {
        let array = r#"[{"id":"ZYL-1","package":"demo","affected":">=1.0.0,<2.0.0","severity":"high","summary":"bad"}]"#;
        let advisories = parse_advisories(array).unwrap();
        assert_eq!(advisories.len(), 1);
        assert_eq!(advisories[0].severity, "high");
        // JSON Lines form parses the same entries.
        let lines = "{\"id\":\"ZYL-1\",\"package\":\"demo\",\"affected\":\">=1.0.0,<2.0.0\"}\n\
                     {\"id\":\"ZYL-2\",\"package\":\"other\",\"affected\":\"1.2.3\"}\n";
        assert_eq!(parse_advisories(lines).unwrap().len(), 2);
        // Ranges: comparators AND together; bare version is exact.
        assert!(affected_matches(">=1.0.0,<2.0.0", "1.5.0").unwrap());
        assert!(!affected_matches(">=1.0.0,<2.0.0", "2.0.0").unwrap());
        assert!(!affected_matches(">=1.0.0,<2.0.0", "0.9").unwrap());
        assert!(affected_matches("1.2.3", "1.2.3").unwrap());
        assert!(!affected_matches("1.2.3", "1.2.4").unwrap());
        assert!(affected_matches("!=1.2.3", "1.2.4").unwrap());
        assert!(affected_matches(">1.2", "1.2.1").unwrap());
        assert!(affected_matches("<=1.2", "1.2.0").unwrap());
        assert!(parse_advisories("[{\"id\":1}]").is_err());
        // Matching over locked packages (direct + transitive alike).
        let packages = vec![
            LockPackage {
                name: "demo".to_string(),
                version: "1.5.0".to_string(),
                hash: "x".to_string(),
                source: "registry".to_string(),
            },
            LockPackage {
                name: "leaf".to_string(),
                version: "0.1.0".to_string(),
                hash: "y".to_string(),
                source: "path:../leaf".to_string(),
            },
        ];
        let matches = audit_matches(&packages, &advisories).unwrap();
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].1.name, "demo");
    }
}
