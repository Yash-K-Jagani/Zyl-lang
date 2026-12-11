//! Content hashing and the build cache (`zyl cache verify`).
//!
//! Hashes are FNV-1a 64 over canonical byte layouts — for drift and
//! tamper detection, not signature security (the hosted registry is
//! cut first; see the Phase 11 plan).

use std::collections::BTreeMap;
use std::path::Path;

/// FNV-1a 64 of `bytes`, as 16 lowercase hex digits.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Hash a directory tree: for each `.zyl` file (sorted by relative
/// path, `/`-separated), feed `relpath \0 contents \0` into the hash.
pub fn hash_tree(root: &Path) -> String {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    collect(root, root, &mut files);
    files.sort();
    let mut bytes: Vec<u8> = Vec::new();
    for (relative, contents) in &files {
        bytes.extend_from_slice(relative.as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(contents);
        bytes.push(0);
    }
    hash_bytes(&bytes)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out);
        } else if path.extension().is_some_and(|ext| ext == "zyl")
            && let Ok(contents) = std::fs::read(&path)
        {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((relative, contents));
        }
    }
}

/// The cache key: content-addressed over source bytes, flags,
/// compiler version, target, runtime version, and dependency hashes.
pub fn cache_key(parts: &CacheKeyParts) -> String {
    let mut bytes: Vec<u8> = Vec::new();
    let mut feed = |label: &str, value: &str| {
        bytes.extend_from_slice(label.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(0);
    };
    feed("source", &parts.source_hash);
    feed("flags", &parts.flags);
    feed("compiler", &parts.compiler_version);
    feed("target", &parts.target);
    feed("runtime", &parts.runtime_version);
    for (name, hash) in &parts.dependency_hashes {
        feed(&format!("dep:{name}"), hash);
    }
    hash_bytes(&bytes)
}

#[derive(Clone, Debug)]
pub struct CacheKeyParts {
    pub source_hash: String,
    pub flags: String,
    pub compiler_version: String,
    pub target: String,
    pub runtime_version: String,
    pub dependency_hashes: BTreeMap<String, String>,
}

// ---------------------------------------------------------------------------
// Incremental check cache
// ---------------------------------------------------------------------------

/// Per-file cache of a previous clean check: the declaration skeleton
/// and the set of `(signature hash, body hash)` pairs whose bodies were
/// verified. On a warm run with the same skeleton, only bodies absent
/// from the set are re-checked.
#[derive(Clone, Debug)]
pub struct CheckCache {
    /// Fingerprint of the compiler binary that wrote the cache.
    pub stamp: u128,
    pub level: u8,
    /// Hash of the source with every function body elided.
    pub skeleton: u64,
    pub pairs: Vec<(u64, u64)>,
}

/// Cache root: `ZYL_CACHE_DIR`, else the platform user cache, else the
/// temporary directory.
pub fn cache_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("ZYL_CACHE_DIR") {
        return std::path::PathBuf::from(dir);
    }
    if cfg!(windows)
        && let Ok(local) = std::env::var("LOCALAPPDATA")
    {
        return std::path::PathBuf::from(local).join("zyl").join("cache");
    }
    if let Ok(home) = std::env::var("HOME") {
        return std::path::PathBuf::from(home).join(".cache").join("zyl");
    }
    std::env::temp_dir().join("zyl-cache")
}

/// File for one checked path (absolute path + contract level).
pub fn check_cache_path(path: &Path, level: Option<u8>) -> std::path::PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let key = format!("{}#{}", canonical.display(), level.unwrap_or(0));
    cache_dir().join(format!("check-{}.idx", hash_bytes(key.as_bytes())))
}

/// Fingerprint of the running compiler binary, so a rebuild invalidates
/// caches written by an older compiler.
pub fn compiler_stamp() -> u128 {
    let Ok(exe) = std::env::current_exe() else {
        return 0;
    };
    let Ok(metadata) = std::fs::metadata(exe) else {
        return 0;
    };
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|delta| delta.as_nanos())
        .unwrap_or(0)
}

impl CheckCache {
    pub fn load(path: &Path, level: Option<u8>) -> Option<Self> {
        let text = std::fs::read_to_string(check_cache_path(path, level)).ok()?;
        Self::parse(&text)
    }

    fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()? != "zyl-check-cache 1" {
            return None;
        }
        let stamp = lines.next()?.strip_prefix("stamp ")?;
        let level = lines.next()?.strip_prefix("level ")?;
        let skeleton = lines.next()?.strip_prefix("skeleton ")?;
        let count = lines.next()?.strip_prefix("pairs ")?;
        let stamp = stamp.trim().parse().ok()?;
        let level = level.trim().parse().ok()?;
        let skeleton = u64::from_str_radix(skeleton.trim(), 16).ok()?;
        let count: usize = count.trim().parse().ok()?;
        let mut pairs = Vec::with_capacity(count);
        for line in lines.take(count) {
            let mut parts = line.split_whitespace();
            let sig = u64::from_str_radix(parts.next()?, 16).ok()?;
            let body = u64::from_str_radix(parts.next()?, 16).ok()?;
            pairs.push((sig, body));
        }
        Some(Self {
            stamp,
            level,
            skeleton,
            pairs,
        })
    }

    pub fn store(&self, path: &Path, level: Option<u8>) -> std::io::Result<()> {
        let target = check_cache_path(path, level);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = self.to_text();
        let temporary = target.with_extension("tmp");
        std::fs::write(&temporary, text)?;
        std::fs::rename(&temporary, target)
    }

    /// The on-disk text format (versioned so a future change is a clean
    /// miss rather than misinterpreted bytes).
    pub fn to_text(&self) -> String {
        let mut text = String::with_capacity(32 + self.pairs.len() * 35);
        text.push_str("zyl-check-cache 1\n");
        text.push_str(&format!("stamp {}\n", self.stamp));
        text.push_str(&format!("level {}\n", self.level));
        text.push_str(&format!("skeleton {:016x}\n", self.skeleton));
        text.push_str(&format!("pairs {}\n", self.pairs.len()));
        for (sig, body) in &self.pairs {
            text.push_str(&format!("{sig:016x} {body:016x}\n"));
        }
        text
    }

    pub fn clear(path: &Path, level: Option<u8>) {
        let _ = std::fs::remove_file(check_cache_path(path, level));
    }

    /// Whether this cache applies to a run with `stamp`, `level` and
    /// this file's declaration skeleton.
    pub fn matches(&self, stamp: u128, level: Option<u8>, skeleton: u64) -> bool {
        self.stamp == stamp && self.level == level.unwrap_or(0) && self.skeleton == skeleton
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> CheckCache {
        CheckCache {
            stamp: 42,
            level: 2,
            skeleton: 0xdead_beef,
            pairs: vec![(1, 2), (3, 4)],
        }
    }

    #[test]
    fn cache_text_round_trips() {
        let cache = sample();
        let text = cache.to_text();
        let parsed = CheckCache::parse(&text).expect("parse");
        assert_eq!(parsed.stamp, cache.stamp);
        assert_eq!(parsed.level, cache.level);
        assert_eq!(parsed.skeleton, cache.skeleton);
        assert_eq!(parsed.pairs, cache.pairs);
    }

    #[test]
    fn cache_rejects_other_versions_and_truncation() {
        assert!(CheckCache::parse("zyl-check-cache 2\n").is_none());
        let missing_pairs = "zyl-check-cache 1\nstamp 1\nlevel 0\npairs 0\n";
        assert!(CheckCache::parse(missing_pairs).is_none());
    }

    #[test]
    fn matches_requires_stamp_level_and_skeleton() {
        let cache = sample();
        assert!(cache.matches(42, Some(2), 0xdead_beef));
        assert!(!cache.matches(43, Some(2), 0xdead_beef));
        assert!(!cache.matches(42, Some(1), 0xdead_beef));
        assert!(!cache.matches(42, Some(2), 0));
    }
}
