//! Signed release artifacts: detached Ed25519 signatures plus a SHA-256
//! digest. Signing is a maintainer action; verification ships in the
//! same binary so an installed `zyl` can check a download anywhere.

use std::path::{Path, PathBuf};

/// A parsed detached signature file.
#[derive(Clone, Debug, PartialEq)]
pub struct SignatureFile {
    pub file: String,
    pub sha256: String,
    pub public_key: [u8; 32],
    pub signature: [u8; 64],
}

impl SignatureFile {
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, String> {
        let mut lines = text.lines();
        if lines.next() != Some("zyl-signature 1") {
            return Err("not a zyl signature file (missing `zyl-signature 1`)".to_string());
        }
        let mut algorithm = None;
        let mut file = None;
        let mut sha256 = None;
        let mut public_key = None;
        let mut signature = None;
        for line in lines {
            let mut parts = line.splitn(2, ' ');
            let Some(key) = parts.next() else {
                continue;
            };
            let value = parts.next().unwrap_or("").trim();
            match key {
                "algorithm" => algorithm = Some(value.to_string()),
                "file" => file = Some(value.to_string()),
                "sha256" => sha256 = Some(value.to_string()),
                "public-key" => {
                    public_key = Some(parse_hex_32(value).map_err(|_| "bad public key hex")?)
                }
                "signature" => {
                    signature = Some(parse_hex_64(value).map_err(|_| "bad signature hex")?)
                }
                _ => {}
            }
        }
        if algorithm.as_deref() != Some("ed25519") {
            return Err("unsupported signature algorithm (only ed25519)".to_string());
        }
        Ok(Self {
            file: file.unwrap_or_else(|| "<unknown>".to_string()),
            sha256: sha256.unwrap_or_default(),
            public_key: public_key.ok_or("signature file has no public key")?,
            signature: signature.ok_or("signature file has no signature")?,
        })
    }

    pub fn render(&self) -> String {
        format!(
            "zyl-signature 1\nalgorithm ed25519\nfile {}\nsha256 {}\npublic-key {}\nsignature {}\n",
            self.file,
            self.sha256,
            hex(&self.public_key),
            hex(&self.signature)
        )
    }
}

/// Sign `path`, writing `<path>.sig` (or `out`). Returns the signature
/// file written.
pub fn sign_file(path: &Path, seed_hex: &str, out: Option<&Path>) -> Result<PathBuf, String> {
    let seed = parse_hex_32(seed_hex.trim()).map_err(|_| {
        "invalid signing key: expected 32 bytes of hex (a 64-character seed)".to_string()
    })?;
    let bytes = std::fs::read(path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let public = zyl_crypto::public_key(&seed);
    let signature = zyl_crypto::sign(&seed, &bytes);
    let record = SignatureFile {
        file: path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string()),
        sha256: hex(&zyl_crypto::sha256(&bytes)),
        public_key: public,
        signature,
    };
    let target = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_signature_path(path));
    std::fs::write(&target, record.render())
        .map_err(|error| format!("cannot write `{}`: {error}", target.display()))?;
    Ok(target)
}

/// Verify `path` against a detached signature file. When `public` is
/// `Some`, the signing key must match it (pinning); otherwise the key
/// embedded in the signature file is used.
pub fn verify_file(
    path: &Path,
    sig_path: Option<&Path>,
    public: Option<&str>,
) -> Result<SignatureFile, String> {
    let sig_path = sig_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_signature_path(path));
    let record = SignatureFile::read(&sig_path)?;
    let bytes = std::fs::read(path)
        .map_err(|error| format!("cannot read `{}`: {error}", path.display()))?;
    let digest = hex(&zyl_crypto::sha256(&bytes));
    if record.sha256 != digest {
        return Err(format!(
            "`{}` does not match its signed digest (expected {}, got {digest})",
            path.display(),
            record.sha256
        ));
    }
    if let Some(expected) = public {
        let expected = parse_hex_32(expected.trim())
            .map_err(|_| "invalid --public-key: expected 32 bytes of hex".to_string())?;
        if expected != record.public_key {
            return Err(format!(
                "signature key {} does not match the pinned key {}",
                hex(&record.public_key),
                hex(&expected)
            ));
        }
    }
    if !zyl_crypto::verify(&record.public_key, &bytes, &record.signature) {
        return Err(format!(
            "signature for `{}` is invalid (signed by {})",
            path.display(),
            hex(&record.public_key)
        ));
    }
    Ok(record)
}

/// Generate a fresh signing seed and report both keys.
pub fn keygen() -> std::io::Result<([u8; 32], [u8; 32])> {
    let seed = zyl_crypto::random_seed()?;
    Ok((seed, zyl_crypto::public_key(&seed)))
}

fn default_signature_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".sig");
    PathBuf::from(name)
}

fn parse_hex_32(text: &str) -> Result<[u8; 32], ()> {
    let bytes = parse_hex(text)?;
    bytes.try_into().map_err(|_| ())
}

fn parse_hex_64(text: &str) -> Result<[u8; 64], ()> {
    let bytes = parse_hex(text)?;
    bytes.try_into().map_err(|_| ())
}

fn parse_hex(text: &str) -> Result<Vec<u8>, ()> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return Err(());
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&text[index..index + 2], 16).map_err(|_| ()))
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("zyl-release-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn sign_and_verify_round_trip() {
        let dir = scratch("round-trip");
        let archive = dir.join("zyl-1.0.0.tar.gz");
        std::fs::write(&archive, b"release bytes").expect("write archive");
        let sig = sign_file(&archive, SEED, None).expect("sign");
        assert!(sig.exists());
        let record = verify_file(&archive, None, None).expect("verify");
        assert_eq!(
            record.public_key,
            zyl_crypto::public_key(&parse_hex_32(SEED).unwrap())
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_archive_is_rejected() {
        let dir = scratch("tamper");
        let archive = dir.join("zyl-1.0.0.tar.gz");
        std::fs::write(&archive, b"release bytes").expect("write archive");
        sign_file(&archive, SEED, None).expect("sign");
        std::fs::write(&archive, b"release bytez").expect("tamper");
        assert!(verify_file(&archive, None, None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pinned_key_is_enforced() {
        let dir = scratch("pin");
        let archive = dir.join("zyl-1.0.0.tar.gz");
        std::fs::write(&archive, b"release bytes").expect("write archive");
        sign_file(&archive, SEED, None).expect("sign");
        let other = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
        assert!(verify_file(&archive, None, Some(other)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
