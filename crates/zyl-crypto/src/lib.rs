//! Dependency-free primitives used to sign release archives.
//!
//! SHA-256 identifies artifacts, SHA-512 and the Edwards25519 group back
//! a plain Ed25519 signature (RFC 8032). Keeping these in-tree means the
//! compiler can verify a download on any host without a TLS or crypto
//! dependency, and the release scripts work on Windows and Linux alike.
//!
//! This is signature tooling for release artifacts, not a general
//! purpose cryptography library: the API is deliberately tiny.

pub mod ed25519;
pub mod sha256;
pub mod sha512;

pub use ed25519::{public_key, random_seed, sign, verify};
pub use sha256::sha256;
pub use sha512::sha512;
