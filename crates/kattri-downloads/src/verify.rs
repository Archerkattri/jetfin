//! Checksum verification of a committed download.
//!
//! Rules:
//! - Only a checksum that the server provided is used. No checksum is ever invented.
//! - The hash algorithm is the one the server named. A stronger one is never substituted.
//! - No server checksum means the download commits as [`Verification::Unverified`].
//! - A checksum that does not match is [`VerifyError::Mismatch`]; the caller fails the job.
//!
//! The same streaming pass also computes a local SHA-256 content digest. That digest is
//! evidence about the bytes on this machine, not a server checksum: it never changes
//! [`Verification`], and an HTTP `ETag` or a Jellyfin metadata ETag is never converted into
//! one.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha1::Sha1;
use sha2::{Digest, Sha256};

const READ_CHUNK: usize = 64 * 1024;
/// Hex characters in a SHA-256 value.
pub const SHA256_HEX_LEN: usize = 64;
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Algorithms this module can store in a local content digest. Only SHA-256 is produced.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DigestAlgorithm {
    Sha256,
}

impl DigestAlgorithm {
    fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "sha256" => Some(Self::Sha256),
            _ => None,
        }
    }
}

/// A locally computed digest of a complete file.
///
/// This is deliberately separate from [`ServerChecksum`]. It records the byte size it
/// covers and is produced only by hashing the file, or by parsing a stored value that
/// [`ContentDigest::validate`] accepts. It is not an HTTP validator: an `ETag` or
/// `Last-Modified` value is never turned into one.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ContentDigest {
    algorithm: DigestAlgorithm,
    value: String,
    size: u64,
}

impl ContentDigest {
    /// Builds a digest from a stored algorithm name, hex value and covered byte size.
    /// The value is normalized to lowercase; `None` means an unknown algorithm or bad hex.
    pub fn parse(algorithm: &str, value: &str, size: u64) -> Option<Self> {
        let algorithm = DigestAlgorithm::parse(algorithm)?;
        let value = value.trim().to_ascii_lowercase();
        if value.len() != SHA256_HEX_LEN || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self {
            algorithm,
            value,
            size,
        })
    }

    pub fn algorithm(&self) -> DigestAlgorithm {
        self.algorithm
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Checks the stored shape. A manifest validates this before trusting the value.
    pub fn validate(&self) -> Result<(), &'static str> {
        match self.algorithm {
            DigestAlgorithm::Sha256 => {
                if self.value.len() != SHA256_HEX_LEN
                    || !self
                        .value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
                {
                    return Err("content digest is not a lowercase SHA-256 hex value");
                }
            }
        }
        Ok(())
    }

    /// Streams the file once and compares its SHA-256 and size with this digest.
    pub fn check(&self, path: &Path) -> Result<DigestCheck, VerifyError> {
        check_content_digest(path, self)
    }
}

/// Algorithms this module can compute. MD5 is intentionally absent: no MD5 implementation
/// is in the workspace, and a server MD5 value is treated as "not provided" rather than
/// being compared with a different algorithm.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Algorithm {
    Sha1,
    Sha256,
}

/// A checksum the server reported for the original file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServerChecksum {
    algorithm: Algorithm,
    hex: String,
}

impl ServerChecksum {
    /// Parses a server-provided algorithm name and lowercase or uppercase hex digest.
    /// Returns `None` for unknown algorithms (including MD5) or a malformed digest.
    pub fn parse(algorithm: &str, hex: &str) -> Option<Self> {
        let algorithm = match algorithm.to_ascii_lowercase().as_str() {
            "sha1" => Algorithm::Sha1,
            "sha256" => Algorithm::Sha256,
            _ => return None,
        };
        let expected_len = match algorithm {
            Algorithm::Sha1 => 40,
            Algorithm::Sha256 => SHA256_HEX_LEN,
        };
        let hex = hex.trim().to_ascii_lowercase();
        if hex.len() != expected_len || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self { algorithm, hex })
    }

    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }
}

/// Status of a committed file.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    /// The server's checksum matched.
    Verified,
    /// The server gave no checksum; the file is committed without verification.
    Unverified,
}

/// Result of verifying a complete file: the server-checksum status and the local digest
/// of the same bytes from the same read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEvidence {
    pub verification: Verification,
    pub content_digest: ContentDigest,
}

/// Result of comparing a file with a stored local digest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DigestCheck {
    /// Size and SHA-256 both match.
    Match,
    /// The file is shorter, longer or has different bytes.
    Mismatch,
}

#[derive(Debug, thiserror::Error)]
pub enum VerifyError {
    #[error("file checksum does not match the server's value")]
    Mismatch,
    #[error("local content digest is malformed: {0}")]
    InvalidDigest(&'static str),
    #[error("could not read the file for checksum: {0}")]
    Io(#[from] io::Error),
}

/// Verifies `path` against the server checksum, streaming the file in 64 KiB chunks.
///
/// This is the checksum-only view of [`verify_file_with_digest`]. Without a server checksum
/// the file is not read at all and the result is [`Verification::Unverified`].
pub fn verify_file(
    path: &Path,
    expected: Option<&ServerChecksum>,
) -> Result<Verification, VerifyError> {
    match expected {
        None => Ok(Verification::Unverified),
        Some(expected) => Ok(verify_file_with_digest(path, Some(expected))?.verification),
    }
}

/// Verifies `path` and returns the local SHA-256 digest of the same streamed bytes.
///
/// One pass covers both the server checksum (when one was supplied) and the local digest.
/// The returned `verification` is exactly the server-checksum result; a local digest never
/// upgrades [`Verification::Unverified`] to [`Verification::Verified`].
pub fn verify_file_with_digest(
    path: &Path,
    expected: Option<&ServerChecksum>,
) -> Result<FileEvidence, VerifyError> {
    let streamed = hash_file(path, expected.map(|checksum| checksum.algorithm))?;
    let verification = match expected {
        None => Verification::Unverified,
        Some(expected) => {
            let actual = streamed.server.as_deref().unwrap_or_default();
            if !constant_time_eq(actual.as_bytes(), expected.hex.as_bytes()) {
                return Err(VerifyError::Mismatch);
            }
            Verification::Verified
        }
    };
    Ok(FileEvidence {
        verification,
        content_digest: ContentDigest {
            algorithm: DigestAlgorithm::Sha256,
            value: streamed.sha256,
            size: streamed.size,
        },
    })
}

/// Streams `path` once and compares it with a stored local digest.
///
/// This is pure with respect to download state: it takes no manager, job or UI handle,
/// reads nothing else and can run on any worker thread. A malformed stored digest is
/// refused instead of being compared.
pub fn check_content_digest(
    path: &Path,
    expected: &ContentDigest,
) -> Result<DigestCheck, VerifyError> {
    expected.validate().map_err(VerifyError::InvalidDigest)?;
    let streamed = hash_file(path, None)?;
    if streamed.size != expected.size {
        return Ok(DigestCheck::Mismatch);
    }
    Ok(
        if constant_time_eq(streamed.sha256.as_bytes(), expected.value.as_bytes()) {
            DigestCheck::Match
        } else {
            DigestCheck::Mismatch
        },
    )
}

struct StreamedFile {
    sha256: String,
    /// Hex value for the server's algorithm, when one was requested.
    server: Option<String>,
    size: u64,
}

/// Reads the file once in bounded chunks. SHA-256 is always computed; the server's
/// algorithm reuses that hasher when it is also SHA-256.
fn hash_file(path: &Path, server: Option<Algorithm>) -> io::Result<StreamedFile> {
    let mut file = File::open(path)?;
    let mut sha256 = Sha256::new();
    let mut sha1 = match server {
        Some(Algorithm::Sha1) => Some(Sha1::new()),
        _ => None,
    };
    let mut size = 0u64;
    let mut buffer = vec![0u8; READ_CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        let chunk = &buffer[..read];
        size = size.saturating_add(read as u64);
        sha256.update(chunk);
        if let Some(hasher) = sha1.as_mut() {
            hasher.update(chunk);
        }
    }
    let sha256 = hex(sha256.finalize());
    let server = match server {
        Some(Algorithm::Sha1) => sha1.map(|hasher| hex(hasher.finalize())),
        Some(Algorithm::Sha256) => Some(sha256.clone()),
        None => None,
    };
    Ok(StreamedFile {
        sha256,
        server,
        size,
    })
}

fn hex(bytes: impl AsRef<[u8]>) -> String {
    let bytes = bytes.as_ref();
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[usize::from(byte >> 4)] as char);
        out.push(HEX[usize::from(byte & 0x0f)] as char);
    }
    out
}

/// Compares hex values without stopping at the first difference. Length is not secret, so a
/// length mismatch returns early.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_with(bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("f.bin");
        std::fs::write(&path, bytes).expect("write");
        (dir, path)
    }

    // Known digests of b"abc".
    const SHA1_ABC: &str = "a9993e364706816aba3e25717850c26c9cd0d89d";
    const SHA256_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn matching_server_checksum_verifies() {
        let (_dir, path) = file_with(b"abc");
        let sum = ServerChecksum::parse("SHA1", SHA1_ABC).expect("parse");
        assert_eq!(
            verify_file(&path, Some(&sum)).ok(),
            Some(Verification::Verified)
        );
        let sum = ServerChecksum::parse("sha256", SHA256_ABC).expect("parse");
        assert_eq!(
            verify_file(&path, Some(&sum)).ok(),
            Some(Verification::Verified)
        );
    }

    #[test]
    fn mismatching_server_checksum_fails() {
        let (_dir, path) = file_with(b"abd");
        let sum = ServerChecksum::parse("sha1", SHA1_ABC).expect("parse");
        assert!(matches!(
            verify_file(&path, Some(&sum)),
            Err(VerifyError::Mismatch)
        ));
    }

    #[test]
    fn absent_checksum_commits_as_unverified() {
        let (_dir, path) = file_with(b"anything");
        assert_eq!(
            verify_file(&path, None).ok(),
            Some(Verification::Unverified)
        );
    }

    #[test]
    fn md5_and_malformed_digests_are_not_accepted() {
        assert!(ServerChecksum::parse("md5", "900150983cd24fb0d6963f7d28e17f72").is_none());
        assert!(ServerChecksum::parse("sha1", "not-hex").is_none());
        assert!(ServerChecksum::parse("sha1", SHA256_ABC).is_none());
    }

    #[test]
    fn evidence_carries_server_status_and_a_separate_local_digest() {
        let (_dir, path) = file_with(b"abc");
        let sum = ServerChecksum::parse("sha1", SHA1_ABC).expect("parse");
        let evidence = verify_file_with_digest(&path, Some(&sum)).expect("verify");
        assert_eq!(evidence.verification, Verification::Verified);
        assert_eq!(evidence.content_digest.value(), SHA256_ABC);
        assert_eq!(evidence.content_digest.size(), 3);
        assert_ne!(
            evidence.content_digest.value(),
            SHA1_ABC,
            "the server value is not relabeled as the local digest"
        );
    }

    #[test]
    fn no_server_checksum_stays_unverified_with_a_local_digest() {
        let (_dir, path) = file_with(b"abc");
        let evidence = verify_file_with_digest(&path, None).expect("digest");
        assert_eq!(evidence.verification, Verification::Unverified);
        assert_eq!(evidence.content_digest.value(), SHA256_ABC);
    }

    #[test]
    fn local_digest_check_detects_changed_bytes_and_size() {
        let (_dir, path) = file_with(b"abc");
        let digest = ContentDigest::parse("sha256", SHA256_ABC, 3).expect("parse");
        assert_eq!(digest.check(&path).ok(), Some(DigestCheck::Match));
        std::fs::write(&path, b"abd").expect("rewrite");
        assert_eq!(digest.check(&path).ok(), Some(DigestCheck::Mismatch));
        std::fs::write(&path, b"abcd").expect("grow");
        assert_eq!(digest.check(&path).ok(), Some(DigestCheck::Mismatch));
    }

    #[test]
    fn an_etag_or_quoted_value_is_not_a_content_digest() {
        assert!(ContentDigest::parse("etag", SHA256_ABC, 3).is_none());
        assert!(ContentDigest::parse("sha256", &format!("\"{SHA256_ABC}\""), 3).is_none());
        let digest = ContentDigest::parse("sha256", SHA256_ABC, 3).expect("parse");
        let json = serde_json::to_value(&digest).expect("json");
        assert!(json.get("etag").is_none());
    }

    #[test]
    fn malformed_or_unknown_digest_data_is_refused() {
        assert!(ContentDigest::parse("sha256", "not-hex", 3).is_none());
        assert!(ContentDigest::parse("md5", SHA256_ABC, 3).is_none());
        let mut digest = ContentDigest::parse("sha256", SHA256_ABC, 3).expect("parse");
        digest.value.truncate(10);
        assert!(digest.validate().is_err());
        digest.value = SHA256_ABC.to_ascii_uppercase();
        assert!(digest.validate().is_err(), "stored form is canonical");
        assert!(matches!(
            digest.check(std::path::Path::new("unused")),
            Err(VerifyError::InvalidDigest(_))
        ));
    }

    #[test]
    fn content_digest_round_trips_and_refuses_unknown_fields() {
        let digest = ContentDigest::parse("sha256", SHA256_ABC, 3).expect("parse");
        let text = serde_json::to_string(&digest).expect("json");
        assert_eq!(
            text,
            format!("{{\"algorithm\":\"sha256\",\"value\":\"{SHA256_ABC}\",\"size\":3}}")
        );
        assert_eq!(
            serde_json::from_str::<ContentDigest>(&text).expect("read"),
            digest
        );
        let with_etag = format!(
            "{{\"algorithm\":\"sha256\",\"value\":\"{SHA256_ABC}\",\"size\":3,\"etag\":\"v1\"}}"
        );
        assert!(serde_json::from_str::<ContentDigest>(&with_etag).is_err());
    }
}
