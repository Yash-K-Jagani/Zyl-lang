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
