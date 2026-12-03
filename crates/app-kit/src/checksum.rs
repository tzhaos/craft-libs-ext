//! Pure-Rust file SHA-256 hashing and Paste-to-Verify digest matching.

use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Single computed cryptographic or CRC digest entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DigestEntry {
    pub algorithm: String,
    pub value: String,
}

/// Result of comparing a user-pasted hash against computed digests.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HashMatchStatus {
    Empty,
    Matched { algorithm: String, digest: String },
    Mismatch,
}

/// Streams a file in 64 KiB chunks and returns its lowercase hex SHA-256 digest.
pub fn compute_sha256_file(path: &Path) -> Result<String, std::io::Error> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let bytes = hasher.finalize();
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Normalizes a user-pasted hash string (tolerates `sha256:...`, `SHA-256=...`, and `sha256sum` `"<hex>  filename"` lines).
#[must_use]
pub fn normalize_pasted_digest(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let body = trimmed.split_once(':').or_else(|| trimmed.split_once('=')).map_or(trimmed, |(_, rhs)| rhs.trim());
    body.split_whitespace().next().unwrap_or("").to_ascii_lowercase()
}

/// Compares a pasted hash against a slice of computed [`DigestEntry`] values.
#[must_use]
pub fn match_pasted_hash(pasted: &str, digests: &[DigestEntry]) -> HashMatchStatus {
    let cleaned = normalize_pasted_digest(pasted);
    if cleaned.is_empty() {
        return HashMatchStatus::Empty;
    }
    for entry in digests {
        if entry.value.eq_ignore_ascii_case(&cleaned) {
            return HashMatchStatus::Matched { algorithm: entry.algorithm.clone(), digest: entry.value.clone() };
        }
    }
    HashMatchStatus::Mismatch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_paste_verification_work() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, b"hello craft").expect("write");
        let hex = compute_sha256_file(&file).expect("hash");
        assert_eq!(hex.len(), 64);

        let digests = vec![DigestEntry { algorithm: "SHA-256".to_owned(), value: hex.clone() }];
        let pasted = format!("SHA256: {}  sample.txt", hex.to_uppercase());
        assert_eq!(match_pasted_hash(&pasted, &digests), HashMatchStatus::Matched { algorithm: "SHA-256".to_owned(), digest: hex });
        assert_eq!(match_pasted_hash("deadbeef", &digests), HashMatchStatus::Mismatch);
    }
}
