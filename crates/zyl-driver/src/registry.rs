//! A signing, hosting and fetching registry for Zyl packages.
//!
//! A package is a directory of `.zyl` sources plus its `zyl.toml`. The
//! registry publishes one signed index per `name@version` and serves the
//! source files over plain HTTP; the client verifies the signature, the
//! per-file SHA-256, and a pinned public key before installing anything.
//!
//! Layout (`<root>` is the registry directory):
//!
//! ```text
//! index/<name>/<version>          signed index
//! files/<name>/<version>/<path>   package bytes
//! yanked/<name>/<version>         marker; versions are never deleted
//! ```
//!
//! There is no TLS here by design: put the server behind a reverse proxy
//! for HTTPS, or use it on a trusted network. Signatures are what make a
//! fetched package trustworthy; TLS only hides it in transit.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use zyl_crypto::{sha256, sign, verify};

/// One file entry in a signed index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    /// Slash-separated path below the package root.
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// A parsed, signature-verified package index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageIndex {
    pub name: String,
    pub version: String,
    pub public_key: [u8; 32],
    pub signature: [u8; 64],
    pub files: Vec<FileEntry>,
}

impl PackageIndex {
    /// The bytes the signature covers: a canonical, sorted manifest.
    pub fn payload(name: &str, version: &str, files: &[FileEntry]) -> Vec<u8> {
        let mut text = format!("zyl-package 1\nname {name}\nversion {version}\n");
        for file in files {
            text.push_str(&format!(
                "file {} {} {}\n",
                file.sha256, file.size, file.path
            ));
        }
        text.into_bytes()
    }

    pub fn render(&self) -> String {
        let mut text = format!(
            "zyl-registry-index 1\nname {}\nversion {}\npublic-key {}\nsignature {}\n",
            self.name,
            self.version,
            hex(&self.public_key),
            hex(&self.signature)
        );
        for file in &self.files {
            text.push_str(&format!(
                "file {} {} {}\n",
                file.sha256, file.size, file.path
            ));
        }
        text
    }

    /// Parse an index and check its signature. The caller still pins the
    /// key; this only proves the file list came from its signer.
    pub fn parse_verified(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some("zyl-registry-index 1") {
            return Err("not a zyl registry index".to_string());
        }
        let mut name = None;
        let mut version = None;
        let mut public_key = None;
        let mut signature = None;
        let mut files = Vec::new();
        for line in lines {
            if let Some(rest) = line.strip_prefix("name ") {
                name = Some(rest.to_string());
            } else if let Some(rest) = line.strip_prefix("version ") {
                version = Some(rest.to_string());
            } else if let Some(rest) = line.strip_prefix("public-key ") {
                public_key = Some(parse_hex::<32>(rest)?);
            } else if let Some(rest) = line.strip_prefix("signature ") {
                signature = Some(parse_hex::<64>(rest)?);
            } else if let Some(rest) = line.strip_prefix("file ") {
                let mut parts = rest.splitn(3, ' ');
                let sha = parts.next().ok_or("malformed file line")?.to_string();
                let size: u64 = parts
                    .next()
                    .ok_or("malformed file line")?
                    .parse()
                    .map_err(|_| "malformed file line size")?;
                let path = parts.next().ok_or("malformed file line path")?;
                check_segment_path(path)?;
                files.push(FileEntry {
                    path: path.to_string(),
                    sha256: sha,
                    size,
                });
            } else if !line.is_empty() {
                return Err(format!("unexpected index line `{line}`"));
            }
        }
        let mut index = Self {
            name: name.ok_or("index has no name")?,
            version: version.ok_or("index has no version")?,
            public_key: public_key.ok_or("index has no public key")?,
            signature: signature.ok_or("index has no signature")?,
            files,
        };
        index.files.sort_by(|a, b| a.path.cmp(&b.path));
        let payload = Self::payload(&index.name, &index.version, &index.files);
        if !verify(&index.public_key, &payload, &index.signature) {
            return Err(format!(
                "index for {}@{} has an invalid signature",
                index.name, index.version
            ));
        }
        Ok(index)
    }
}

/// Publish a project directory as a signed package version.
///
/// Refuses to replace an existing version with different bytes: registry
/// versions are immutable. Re-publishing identical bytes is a no-op.
pub fn publish(
    project_dir: &Path,
    registry_root: &Path,
    seed_hex: &str,
) -> Result<PackageIndex, String> {
    let seed = parse_seed(seed_hex)?;
    let text = std::fs::read_to_string(project_dir.join("zyl.toml"))
        .map_err(|error| format!("cannot read `zyl.toml`: {error}"))?;
    let manifest = zyl_manifest::Manifest::parse(&text).map_err(|error| error.to_string())?;
    let name = manifest.name.clone();
    let version = manifest.version.clone();
    check_segment(&name, "package name")?;
    check_segment(&version, "package version")?;

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    collect_sources(project_dir, project_dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    if files.is_empty() {
        return Err(format!(
            "`{}` has no `.zyl` sources to publish",
            project_dir.display()
        ));
    }
    let mut entries = Vec::with_capacity(files.len());
    for (path, bytes) in &files {
        entries.push(FileEntry {
            path: path.clone(),
            sha256: hex(&sha256(bytes)),
            size: bytes.len() as u64,
        });
    }

    let index_path = registry_root.join("index").join(&name).join(&version);
    let payload = PackageIndex::payload(&name, &version, &entries);
    let new_index = PackageIndex {
        name: name.clone(),
        version: version.clone(),
        public_key: zyl_crypto::public_key(&seed),
        signature: sign(&seed, &payload),
        files: entries,
    };
    if index_path.is_file() {
        let existing = std::fs::read_to_string(&index_path)
            .map_err(|error| format!("cannot read existing index: {error}"))?;
        let existing = PackageIndex::parse_verified(&existing)?;
        if PackageIndex::payload(&existing.name, &existing.version, &existing.files) != payload {
            return Err(format!(
                "`{name}@{version}` is already published with different bytes; \
                 bump the version (registry versions are immutable)"
            ));
        }
        return Ok(existing);
    }

    let files_root = registry_root.join("files").join(&name).join(&version);
    for (path, bytes) in &files {
        let target = files_root.join(path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot create `{}`: {error}", parent.display()))?;
        }
        std::fs::write(&target, bytes)
            .map_err(|error| format!("cannot write `{}`: {error}", target.display()))?;
    }
    if let Some(parent) = index_path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&index_path, new_index.render())
        .map_err(|error| format!("cannot write `{}`: {error}", index_path.display()))?;
    Ok(new_index)
}

/// Mark a published version as yanked. The bytes stay on disk.
pub fn yank(registry_root: &Path, name: &str, version: &str) -> Result<(), String> {
    check_segment(name, "package name")?;
    check_segment(version, "package version")?;
    if !registry_root
        .join("index")
        .join(name)
        .join(version)
        .is_file()
    {
        return Err(format!("`{name}@{version}` is not published"));
    }
    let marker = registry_root.join("yanked").join(name).join(version);
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    std::fs::write(&marker, b"yanked\n").map_err(|error| error.to_string())
}

/// Re-sign every published index for `name` under a new key
/// (payloads unchanged, so file hashes still match the stored
/// bytes). Clients rotate by adding the returned public key to
/// `.zyl/trusted_keys` (or `ZYL_TRUSTED_KEYS`) and removing the old
/// key once every client has moved. Returns the re-signed versions
/// and the new public key.
pub fn rotate_key(
    registry_root: &Path,
    name: &str,
    seed_hex: &str,
) -> Result<(Vec<String>, [u8; 32]), String> {
    check_segment(name, "package name")?;
    let seed = parse_seed(seed_hex)?;
    let public_key = zyl_crypto::public_key(&seed);
    let dir = registry_root.join("index").join(name);
    let entries = std::fs::read_dir(&dir).map_err(|_| format!("`{name}` is not published"))?;
    let mut versions: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
        let index = PackageIndex::parse_verified(&text)?;
        let payload = PackageIndex::payload(&index.name, &index.version, &index.files);
        let rotated = PackageIndex {
            name: index.name.clone(),
            version: index.version.clone(),
            public_key,
            signature: sign(&seed, &payload),
            files: index.files,
        };
        std::fs::write(&path, rotated.render())
            .map_err(|error| format!("cannot write `{}`: {error}", path.display()))?;
        versions.push(index.version);
    }
    if versions.is_empty() {
        return Err(format!("`{name}` is not published"));
    }
    versions.sort();
    Ok((versions, public_key))
}

/// Trusted public keys for a project: `ZYL_TRUSTED_KEYS` (whitespace or
/// comma separated), then `<project>/.zyl/trusted_keys`, then the
/// first-use pin `<project>/.zyl/registry_keys/<name>`.
pub fn trusted_keys(project_dir: &Path, name: &str) -> Result<Vec<[u8; 32]>, String> {
    let mut keys = Vec::new();
    if let Ok(raw) = std::env::var("ZYL_TRUSTED_KEYS") {
        for part in raw.split([' ', ',', ';']) {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            keys.push(parse_hex::<32>(part)?);
        }
    }
    let file = project_dir.join(".zyl").join("trusted_keys");
    if let Ok(text) = std::fs::read_to_string(&file) {
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            keys.push(parse_hex::<32>(line)?);
        }
    }
    let pin = project_dir.join(".zyl").join("registry_keys").join(name);
    if let Ok(text) = std::fs::read_to_string(&pin) {
        keys.push(parse_hex::<32>(text.trim())?);
    }
    keys.sort_unstable();
    keys.dedup();
    Ok(keys)
}

/// Fetch and verify `name@version` from `base_url`, installing it into
/// the project's local registry. First use pins the signing key in
/// `.zyl/registry_keys/<name>` when no trusted keys are configured.
///
/// `base_url` may be a comma-separated list of mirrors: bases are
/// tried in order for the index (first success wins, and its key is
/// what gets pinned/trusted), and per-file fetches fall back to the
/// next mirror on transport errors. Integrity failures (size/SHA-256
/// mismatch, bad signature) are hard errors — never masked by
/// falling through to another mirror.
pub fn install(
    project_dir: &Path,
    name: &str,
    version: &str,
    base_url: &str,
) -> Result<PackageIndex, String> {
    check_segment(name, "package name")?;
    check_segment(version, "package version")?;
    let bases: Vec<&str> = base_url
        .split(',')
        .map(|part| part.trim().trim_end_matches('/'))
        .filter(|part| !part.is_empty())
        .collect();
    if bases.is_empty() {
        return Err("no registry URL configured (set ZYL_REGISTRY_URL)".to_string());
    }
    let mut fetched: Option<(PackageIndex, usize)> = None;
    let mut last_error = String::new();
    for (position, base) in bases.iter().enumerate() {
        let index_url = format!("{base}/index/{name}/{version}");
        let body = match fetch(&index_url) {
            Ok(body) => body,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        let text = String::from_utf8(body)
            .map_err(|_| format!("index from `{index_url}` is not UTF-8"))?;
        fetched = Some((PackageIndex::parse_verified(&text)?, position));
        break;
    }
    let Some((index, base_position)) = fetched else {
        return Err(last_error);
    };
    if index.name != name || index.version != version {
        return Err(format!(
            "registry returned `{}@{}` for `{name}@{version}`",
            index.name, index.version
        ));
    }

    let trusted = trusted_keys(project_dir, name)?;
    if trusted.is_empty() {
        let pin_dir = project_dir.join(".zyl").join("registry_keys");
        std::fs::create_dir_all(&pin_dir).map_err(|error| error.to_string())?;
        std::fs::write(pin_dir.join(name), hex(&index.public_key))
            .map_err(|error| format!("cannot pin registry key: {error}"))?;
        eprintln!(
            "zyl registry: pinned `{name}` to key {} (store it in .zyl/trusted_keys to rotate hosts)",
            hex(&index.public_key)
        );
    } else if !trusted.contains(&index.public_key) {
        return Err(format!(
            "`{name}@{version}` is signed by {}, which is not in the trusted keys",
            hex(&index.public_key)
        ));
    }

    let target = project_registry_dir(project_dir).join(name).join(version);
    if target.is_dir() {
        return Ok(index);
    }
    let staging = target.with_extension("partial");
    let _ = std::fs::remove_dir_all(&staging);
    let result = (|| -> Result<(), String> {
        for file in &index.files {
            let encoded = encode_path(&file.path);
            // Transport errors fall through to the next mirror;
            // integrity failures below are hard errors.
            let mut bytes = None;
            let mut fetch_error = String::new();
            for offset in 0..bases.len() {
                let candidate = bases[(base_position + offset) % bases.len()];
                let url = format!("{candidate}/files/{name}/{version}/{encoded}");
                match fetch(&url) {
                    Ok(got) => {
                        bytes = Some(got);
                        break;
                    }
                    Err(error) => fetch_error = error,
                }
            }
            let Some(bytes) = bytes else {
                return Err(fetch_error);
            };
            if bytes.len() as u64 != file.size {
                return Err(format!(
                    "`{}` has the wrong size (index {}, download {})",
                    file.path,
                    file.size,
                    bytes.len()
                ));
            }
            let digest = hex(&sha256(&bytes));
            if digest != file.sha256 {
                return Err(format!(
                    "`{}` failed its SHA-256 check (index {}, download {digest})",
                    file.path, file.sha256
                ));
            }
            let path = staging.join(&file.path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::rename(&staging, &target)
            .map_err(|error| format!("cannot install `{name}@{version}`: {error}"))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result.map(|()| index)
}

fn project_registry_dir(project_dir: &Path) -> PathBuf {
    match std::env::var_os("ZYL_REGISTRY") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => project_dir.join(".zyl").join("registry"),
    }
}

/// Serve a registry directory until `stop` is set. The bound address is
/// returned after the loop ends; `start` is the non-blocking variant.
pub fn serve(root: &Path, addr: &str, stop: Option<Arc<AtomicBool>>) -> Result<String, String> {
    let (bound, listener) = bind(addr)?;
    let stop = stop.unwrap_or_default();
    accept_loop(listener, root.to_path_buf(), stop);
    Ok(bound)
}

/// Bind a registry server in a background thread. Returns the address
/// and the flag that stops it.
pub fn start(root: &Path, addr: &str) -> Result<(String, Arc<AtomicBool>), String> {
    let (bound, listener) = bind(addr)?;
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let root = root.to_path_buf();
    std::thread::spawn(move || accept_loop(listener, root, flag));
    Ok((bound, stop))
}

fn bind(addr: &str) -> Result<(String, TcpListener), String> {
    let listener =
        TcpListener::bind(addr).map_err(|error| format!("cannot bind `{addr}`: {error}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|error| format!("cannot configure listener: {error}"))?;
    let bound = listener
        .local_addr()
        .map_err(|error| error.to_string())?
        .to_string();
    Ok((bound, listener))
}

fn accept_loop(listener: TcpListener, root: PathBuf, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _)) => {
                let root = root.clone();
                std::thread::spawn(move || {
                    let _ = handle_connection(stream, &root);
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

/// Bearer-token check: no token configured → open; otherwise the
/// request must carry `Authorization: Bearer <token>`.
fn authorized(request: &str, token: Option<&str>) -> bool {
    let Some(token) = token else {
        return true;
    };
    let presented = request
        .lines()
        .find_map(|header| {
            let (name, value) = header.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("authorization")
                .then(|| value.trim().to_string())
        })
        .unwrap_or_default();
    presented == format!("Bearer {token}")
}

fn handle_connection(mut stream: TcpStream, root: &Path) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buffer = [0u8; 4096];
    let read = stream.read(&mut buffer)?;
    let request = String::from_utf8_lossy(&buffer[..read]);
    let Some(line) = request.lines().next() else {
        return respond(&mut stream, 400, "bad request", b"bad request\n");
    };
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let path = target.split('?').next().unwrap_or("");
    // Optional bearer auth: when ZYL_REGISTRY_TOKEN is set on the
    // server, every request (including /health) must present it.
    // Publishing/yanking stay local filesystem operations; the
    // token gates read access for private registries.
    let token = std::env::var("ZYL_REGISTRY_TOKEN")
        .ok()
        .filter(|token| !token.is_empty());
    if !authorized(&request, token.as_deref()) {
        return respond(&mut stream, 401, "unauthorized", b"unauthorized\n");
    }
    if method != "GET" && method != "HEAD" {
        return respond(
            &mut stream,
            405,
            "method not allowed",
            b"method not allowed\n",
        );
    }
    let (status, content_type, body) = route(root, path);
    if method == "HEAD" {
        let header = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes())
    } else {
        respond(&mut stream, status, content_type, &body)
    }
}

fn route(root: &Path, path: &str) -> (u16, &'static str, Vec<u8>) {
    if path == "/health" {
        return (200, "text/plain", b"ok\n".to_vec());
    }
    let decoded = match decode_path(path) {
        Some(decoded) => decoded,
        None => return (400, "text/plain", b"bad path\n".to_vec()),
    };
    let segments: Vec<&str> = decoded.trim_start_matches('/').split('/').collect();
    match segments.as_slice() {
        ["index", name, version] => serve_index(root, name, version),
        ["files", name, version, rest @ ..] if !rest.is_empty() => {
            serve_file(root, name, version, rest)
        }
        ["versions", name] => serve_versions(root, name),
        _ => (404, "text/plain", b"not found\n".to_vec()),
    }
}

fn serve_index(root: &Path, name: &str, version: &str) -> (u16, &'static str, Vec<u8>) {
    if check_segment(name, "name").is_err() || check_segment(version, "version").is_err() {
        return (400, "text/plain", b"bad name\n".to_vec());
    }
    if root.join("yanked").join(name).join(version).is_file() {
        return (410, "text/plain", b"version yanked\n".to_vec());
    }
    match std::fs::read(root.join("index").join(name).join(version)) {
        Ok(body) => (200, "text/plain", body),
        Err(_) => (404, "text/plain", b"not found\n".to_vec()),
    }
}

fn serve_file(
    root: &Path,
    name: &str,
    version: &str,
    rest: &[&str],
) -> (u16, &'static str, Vec<u8>) {
    if check_segment(name, "name").is_err() || check_segment(version, "version").is_err() {
        return (400, "text/plain", b"bad name\n".to_vec());
    }
    if root.join("yanked").join(name).join(version).is_file() {
        return (410, "text/plain", b"version yanked\n".to_vec());
    }
    let relative = rest.join("/");
    if check_segment_path(&relative).is_err() {
        return (400, "text/plain", b"bad path\n".to_vec());
    }
    match std::fs::read(root.join("files").join(name).join(version).join(&relative)) {
        Ok(body) => (200, "application/octet-stream", body),
        Err(_) => (404, "text/plain", b"not found\n".to_vec()),
    }
}

fn serve_versions(root: &Path, name: &str) -> (u16, &'static str, Vec<u8>) {
    if check_segment(name, "name").is_err() {
        return (400, "text/plain", b"bad name\n".to_vec());
    }
    let Ok(entries) = std::fs::read_dir(root.join("index").join(name)) else {
        return (404, "text/plain", b"not found\n".to_vec());
    };
    let mut versions: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    versions.sort();
    let mut body = versions.join("\n");
    body.push('\n');
    (200, "text/plain", body.into_bytes())
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(body)
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        _ => "Error",
    }
}

/// Fetch `http://host[:port]/path` and return the body. Plain HTTP only:
/// signatures protect the bytes, TLS is left to a reverse proxy.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("unsupported registry URL `{url}` (only http:// is built in)"))?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    if authority.is_empty() {
        return Err(format!("registry URL `{url}` has no host"));
    }
    let address = if authority.contains(':') {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    let mut stream = TcpStream::connect_timeout(
        &address
            .parse()
            .map_err(|_| format!("invalid registry host `{authority}`"))?,
        Duration::from_secs(10),
    )
    .map_err(|error| format!("cannot reach `{authority}`: {error}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .map_err(|error| error.to_string())?;
    let auth = match std::env::var("ZYL_REGISTRY_TOKEN") {
        Ok(token) if !token.is_empty() => format!("Authorization: Bearer {token}\r\n"),
        _ => String::new(),
    };
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\nAccept: */*\r\n{auth}\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|error| format!("cannot send request to `{authority}`: {error}"))?;
    let mut response = Vec::new();
    stream
        .read_to_end(&mut response)
        .map_err(|error| format!("cannot read from `{authority}`: {error}"))?;
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| format!("malformed response from `{authority}`"))?;
    let head = String::from_utf8_lossy(&response[..split]);
    let body = response[split + 4..].to_vec();
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or_else(|| format!("malformed status from `{authority}`"))?;
    if status != 200 {
        return Err(format!(
            "`{url}` returned HTTP {status}: {}",
            String::from_utf8_lossy(&body).trim()
        ));
    }
    Ok(body)
}

fn collect_sources(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|error| format!("cannot read `{}`: {error}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name.starts_with('.') || name == "vendor" || name == "target" {
                continue;
            }
            collect_sources(root, &path, out)?;
        } else if name.ends_with(".zyl") || name == "zyl.toml" {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "package path escaped its root".to_string())?
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            check_segment_path(&relative)?;
            let bytes = std::fs::read(&path)
                .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
            out.push((relative, bytes));
        }
    }
    Ok(())
}

fn check_segment(value: &str, what: &str) -> Result<(), String> {
    if value.is_empty() || value == "." || value == ".." || value.contains(['/', '\\', ':', '\0']) {
        return Err(format!("invalid {what} `{value}`"));
    }
    Ok(())
}

fn check_segment_path(path: &str) -> Result<(), String> {
    if path.is_empty() || path.starts_with('/') || path.contains('\\') {
        return Err(format!("invalid package path `{path}`"));
    }
    for segment in path.split('/') {
        check_segment(segment, "path segment")?;
    }
    Ok(())
}

fn parse_seed(text: &str) -> Result<[u8; 32], String> {
    parse_hex::<32>(text.trim()).map_err(|_| {
        "invalid signing key: expected 32 bytes of hex (a 64-character seed)".to_string()
    })
}

fn parse_hex<const N: usize>(text: &str) -> Result<[u8; N], String> {
    let text = text.trim();
    if text.len() != N * 2 {
        return Err(format!("expected {} hex characters", N * 2));
    }
    let mut out = [0u8; N];
    for index in 0..N {
        out[index] = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16)
            .map_err(|_| "invalid hex".to_string())?;
    }
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02x}"));
        }
    }
    out
}

fn decode_path(path: &str) -> Option<String> {
    let bytes = path.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = path.get(index + 1..index + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// One `name` → available versions map from a registry index tree.
pub fn versions(root: &Path, name: &str) -> Result<Vec<String>, String> {
    let mut versions: Vec<String> = std::fs::read_dir(root.join("index").join(name))
        .map_err(|error| format!("cannot list `{name}`: {error}"))?
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect();
    versions.sort();
    Ok(versions)
}

/// Local registry contents by package. Accepts either a project store
/// (`<root>/<name>/<version>`) or a server root (`<root>/index/<name>/<version>`).
pub fn local_index(root: &Path) -> Result<BTreeMap<String, Vec<String>>, String> {
    let mut map = BTreeMap::new();
    let server = root.join("index").is_dir();
    let index_root = if server {
        root.join("index")
    } else {
        root.to_path_buf()
    };
    let Ok(entries) = std::fs::read_dir(&index_root) else {
        return Ok(map);
    };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if matches!(name.as_str(), "files" | "index" | "yanked") {
            continue;
        }
        let mut versions: Vec<String> = std::fs::read_dir(entry.path())
            .map_err(|error| error.to_string())?
            .flatten()
            .filter(|version| {
                // A server root stores `<name>/<version>` index files; a
                // project store keeps `<name>/<version>/` directories.
                if server {
                    version.path().is_file()
                } else {
                    version.path().is_dir()
                }
            })
            .filter_map(|version| version.file_name().into_string().ok())
            .collect();
        versions.sort();
        map.insert(name, versions);
    }
    Ok(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zyl-registry-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    fn project(dir: &Path, name: &str, version: &str) -> PathBuf {
        let root = dir.join("project");
        std::fs::create_dir_all(root.join("src")).expect("src");
        std::fs::write(
            root.join("zyl.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2026\"\n"),
        )
        .expect("manifest");
        std::fs::write(
            root.join("src").join("lib.zyl"),
            "fn answer() -> int {\n    42\n}\n",
        )
        .expect("source");
        root
    }

    #[test]
    fn rotate_key_resigns_indexes() {
        let dir = scratch("rotate");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        let old_index = publish(&project, &registry, SEED).expect("publish");
        let new_seed = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let (versions, new_key) = rotate_key(&registry, "demo", new_seed).expect("rotate");
        assert_eq!(versions, vec!["1.0.0"]);
        assert_eq!(
            new_key,
            zyl_crypto::public_key(&parse_seed(new_seed).unwrap())
        );
        assert_ne!(new_key, old_index.public_key);
        let text = std::fs::read_to_string(registry.join("index/demo/1.0.0")).expect("index");
        let rotated = PackageIndex::parse_verified(&text).expect("rotated index verifies");
        assert_eq!(rotated.public_key, new_key);
        assert_eq!(rotated.files, old_index.files);
        // Rotating an unknown package is an error, not a silent no-op.
        assert!(rotate_key(&registry, "ghost", new_seed).is_err());
    }

    #[test]
    fn mirror_fallback_installs_when_primary_is_down() {
        let dir = scratch("mirror");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        publish(&project, &registry, SEED).expect("publish");
        let (addr, stop) = start(&registry, "127.0.0.1:0").expect("start server");
        let client = dir.join("client");
        std::fs::create_dir_all(client.join(".zyl")).expect("client .zyl");
        std::fs::write(
            client.join(".zyl/trusted_keys"),
            hex(&zyl_crypto::public_key(&parse_seed(SEED).unwrap())),
        )
        .expect("trusted keys");
        // Port 1 refuses fast; the mirror behind it must serve.
        let installed = install(
            &client,
            "demo",
            "1.0.0",
            &format!("http://127.0.0.1:1, http://{addr}"),
        )
        .expect("install via mirror");
        assert_eq!(installed.name, "demo");
        assert!(
            client
                .join(".zyl/registry/demo/1.0.0/src/lib.zyl")
                .is_file()
        );
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn bearer_token_gates_requests() {
        assert!(authorized("GET / HTTP/1.1\r\n\r\n", None));
        assert!(authorized(
            "GET / HTTP/1.1\r\nAuthorization: Bearer s3cret\r\n\r\n",
            Some("s3cret")
        ));
        assert!(!authorized("GET / HTTP/1.1\r\n\r\n", Some("s3cret")));
        assert!(!authorized(
            "GET / HTTP/1.1\r\nAuthorization: Bearer wrong\r\n\r\n",
            Some("s3cret")
        ));
        assert!(!authorized(
            "GET / HTTP/1.1\r\nAuthorization: s3cret\r\n\r\n",
            Some("s3cret")
        ));
    }

    #[test]
    fn publish_and_install_over_http() {
        let dir = scratch("http");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        let index = publish(&project, &registry, SEED).expect("publish");
        assert_eq!(index.name, "demo");
        assert_eq!(index.files.len(), 2);

        let (addr, stop) = start(&registry, "127.0.0.1:0").expect("start server");
        let client = dir.join("client");
        std::fs::create_dir_all(client.join(".zyl")).expect("client .zyl");
        std::fs::write(
            client.join(".zyl/trusted_keys"),
            hex(&zyl_crypto::public_key(&parse_seed(SEED).unwrap())),
        )
        .expect("trusted keys");
        let installed =
            install(&client, "demo", "1.0.0", &format!("http://{addr}")).expect("install");
        assert_eq!(installed, index);
        let source = client.join(".zyl/registry/demo/1.0.0/src/lib.zyl");
        assert!(source.is_file(), "installed source missing");
        assert!(
            std::fs::read_to_string(&source)
                .expect("read source")
                .contains("42")
        );
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn tampered_package_bytes_are_rejected() {
        let dir = scratch("tamper");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        publish(&project, &registry, SEED).expect("publish");
        std::fs::write(
            registry.join("files/demo/1.0.0/src/lib.zyl"),
            "fn answer() -> int {\n    0\n}\n",
        )
        .expect("tamper");
        let (addr, stop) = start(&registry, "127.0.0.1:0").expect("start server");
        let client = dir.join("client");
        let result = install(&client, "demo", "1.0.0", &format!("http://{addr}"));
        assert!(result.is_err());
        assert!(!client.join(".zyl/registry/demo/1.0.0").exists());
        stop.store(true, Ordering::Relaxed);
    }

    #[test]
    fn index_signature_and_pin() {
        let dir = scratch("sig");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        let index = publish(&project, &registry, SEED).expect("publish");
        let text = std::fs::read_to_string(registry.join("index/demo/1.0.0")).expect("index");
        let parsed = PackageIndex::parse_verified(&text).expect("verified");
        assert_eq!(parsed, index);

        let mut tampered = text.clone();
        tampered.push_str("file 00 1 extra.zyl\n");
        assert!(PackageIndex::parse_verified(&tampered).is_err());
    }

    #[test]
    fn versions_are_immutable() {
        let dir = scratch("immutable");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        publish(&project, &registry, SEED).expect("publish");
        std::fs::write(
            project.join("src/lib.zyl"),
            "fn answer() -> int {\n    43\n}\n",
        )
        .expect("edit");
        assert!(publish(&project, &registry, SEED).is_err());
    }

    #[test]
    fn yank_marks_index_gone() {
        let dir = scratch("yank");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        publish(&project, &registry, SEED).expect("publish");
        yank(&registry, "demo", "1.0.0").expect("yank");
        let (status, _, _) = route(&registry, "/index/demo/1.0.0");
        assert_eq!(status, 410);
    }

    #[test]
    fn local_index_reads_server_and_project_roots() {
        let dir = scratch("list");
        let project = project(&dir, "demo", "1.0.0");
        let registry = dir.join("registry");
        publish(&project, &registry, SEED).expect("publish");

        let server = local_index(&registry).expect("server root");
        assert_eq!(server.get("demo"), Some(&vec!["1.0.0".to_string()]));

        let store = dir.join("store");
        std::fs::create_dir_all(store.join("demo/1.0.0/src")).expect("store");
        let project_index = local_index(&store).expect("project store");
        assert_eq!(project_index.get("demo"), Some(&vec!["1.0.0".to_string()]));
    }
}
