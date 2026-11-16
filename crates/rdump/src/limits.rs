use std::path::PathBuf;
use std::time::Duration;

/// Maximum file size we will read in bytes (10 MiB, 10 485 760 bytes).
pub const MAX_FILE_SIZE: u64 = 10 * 1024 * 1024;

/// How many leading bytes [`is_probably_binary`] is applied to when classifying file content.
pub const BINARY_SNIFF_BYTES: usize = 8192;

/// Shortest base64url run accepted for each of a JSON Web Token's first two segments.
const JWT_MIN_SEGMENT_BYTES: usize = 10;

/// Maximum directory depth we will traverse by default.
pub const DEFAULT_MAX_DEPTH: usize = 100;

/// Maximum time we will spend evaluating a single regex against a file's lines.
pub const MAX_REGEX_EVAL_DURATION: Duration = Duration::from_millis(200);

/// Returns true if the byte slice is likely a binary file.
pub fn is_probably_binary(bytes: &[u8]) -> bool {
    bytes.contains(&0)
}

/// PEM/OpenSSH/PGP armor labels of private keys, lowercase, as they follow `-----begin `.
const PRIVATE_KEY_LABELS: [&str; 7] = [
    "private key-----",
    "rsa private key-----",
    "ec private key-----",
    "dsa private key-----",
    "openssh private key-----",
    "encrypted private key-----",
    "pgp private key block-----",
];

/// Light heuristic to skip obvious secrets before printing them.
///
/// Private keys are matched by their armor header: PKCS#8 (`-----BEGIN PRIVATE KEY-----`),
/// encrypted PKCS#8, PKCS#1 RSA, SEC1 EC, DSA, OpenSSH, and PGP private key blocks. Public
/// keys and certificates are not secrets and are not matched.
///
/// JSON Web Tokens are matched by shape (`eyJ` + base64url + `.` + base64url, case-sensitive)
/// rather than by the bare `eyj` substring, which also occurs in identifiers such as
/// `keyJson` or `surveyJs`.
pub fn maybe_contains_secret(content: &str) -> bool {
    let lower = content.to_lowercase();
    contains_private_key_header(&lower)
        || lower.contains("aws_secret_access_key")
        || lower.contains("aws_access_key_id")
        || lower.contains("secret_key=")
        || lower.contains("secret-key=")
        || lower.contains("authorization: bearer")
        || lower.contains("private_key")
        || contains_jwt(content)
}

/// Whether lowercased `lower` contains a private key's armor header ([`PRIVATE_KEY_LABELS`]).
fn contains_private_key_header(lower: &str) -> bool {
    lower.match_indices("-----begin ").any(|(start, marker)| {
        lower.get(start + marker.len()..).is_some_and(|rest| {
            PRIVATE_KEY_LABELS
                .iter()
                .any(|label| rest.starts_with(label))
        })
    })
}

/// Whether `content` contains something shaped like a JSON Web Token's first two segments.
fn contains_jwt(content: &str) -> bool {
    let bytes = content.as_bytes();
    let is_base64url = |byte: &u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    let run_len = |from: usize| {
        bytes.get(from..).map_or(0, |rest| {
            rest.iter().take_while(|byte| is_base64url(byte)).count()
        })
    };
    content.match_indices("eyJ").any(|(start, _)| {
        let header_end = start + 3 + run_len(start + 3);
        header_end - start >= JWT_MIN_SEGMENT_BYTES
            && bytes.get(header_end) == Some(&b'.')
            && run_len(header_end + 1) >= JWT_MIN_SEGMENT_BYTES
    })
}

/// Canonicalize `path` and ensure it stays under `root`. Returns the canonicalized path.
///
/// # Errors
///
/// `path` or `root` cannot be canonicalized (missing, unreadable), or `path` resolves
/// outside `root`.
#[expect(
    clippy::ptr_arg,
    reason = "published 0.1.x signature; `&PathBuf` is kept for compatibility"
)]
pub fn safe_canonicalize(path: &PathBuf, root: &PathBuf) -> anyhow::Result<PathBuf> {
    let canonical_root = dunce::canonicalize(root)?;
    canonicalize_under(path, &canonical_root)
}

/// [`safe_canonicalize`] with the root already canonicalized, for walks that check every file
/// against the same root (canonicalizing the root again per file cost one extra `realpath` of
/// the root for every file searched).
pub(crate) fn canonicalize_under(
    path: &std::path::Path,
    canonical_root: &std::path::Path,
) -> anyhow::Result<PathBuf> {
    let canonical = dunce::canonicalize(path)?;
    if !canonical.starts_with(canonical_root) {
        anyhow::bail!(
            "path {} escapes root {}",
            canonical.display(),
            canonical_root.display()
        );
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn test_is_probably_binary() {
        assert!(is_probably_binary(&[0, 1, 2, 3]));
        assert!(is_probably_binary(b"hello\x00world"));
        assert!(!is_probably_binary(b"hello world"));
        assert!(!is_probably_binary(b"fn main() {}"));
    }

    #[test]
    fn test_maybe_contains_secret_private_key() {
        assert!(maybe_contains_secret("-----BEGIN PRIVATE KEY-----"));
        assert!(maybe_contains_secret(
            "some text with -----begin private key----- in it"
        ));
    }

    /// Fifth-pass audit: `--format cat` printed OpenSSH and RSA private keys in full because
    /// only the PKCS#8 header was recognized.
    #[test]
    fn every_common_private_key_header_is_a_secret() {
        for header in [
            "-----BEGIN RSA PRIVATE KEY-----",
            "-----BEGIN EC PRIVATE KEY-----",
            "-----BEGIN DSA PRIVATE KEY-----",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "-----BEGIN ENCRYPTED PRIVATE KEY-----",
            "-----BEGIN PGP PRIVATE KEY BLOCK-----",
        ] {
            let pem = format!("# deploy key\n{header}\nb3BlbnNzaC1rZXktdjEAAAAA\n");
            assert!(maybe_contains_secret(&pem), "{header}");
        }
    }

    #[test]
    fn public_keys_and_certificates_are_not_secrets() {
        for header in [
            "-----BEGIN PUBLIC KEY-----",
            "-----BEGIN RSA PUBLIC KEY-----",
            "-----BEGIN CERTIFICATE-----",
            "-----BEGIN PGP PUBLIC KEY BLOCK-----",
            "-----BEGIN OPENSSH PUBLIC KEY-----",
            "-----BEGIN SSH2 PUBLIC KEY-----",
        ] {
            assert!(!maybe_contains_secret(header), "{header}");
        }
        assert!(!maybe_contains_secret("-----BEGIN "));
    }

    #[test]
    fn test_maybe_contains_secret_aws() {
        assert!(maybe_contains_secret("aws_secret_access_key=abcd1234"));
        assert!(maybe_contains_secret("AWS_ACCESS_KEY_ID=AKIA..."));
    }

    #[test]
    fn test_maybe_contains_secret_other() {
        assert!(maybe_contains_secret("secret_key=mykey"));
        assert!(maybe_contains_secret("secret-key=mykey"));
        assert!(maybe_contains_secret("Authorization: Bearer token"));
        assert!(maybe_contains_secret(
            "token = \"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig\""
        ));
        assert!(maybe_contains_secret("private_key: xyz"));
    }

    #[test]
    fn jwt_detection_ignores_identifiers_containing_eyj() {
        for source in [
            "const keyJson = load();\nfn main() {}",
            "import surveyJs from 'survey';",
            "let heyJoe = 1; // eyJ alone",
            "eyJhbGciOiJIUzI1NiJ9 header without payload",
            "eyJabc.def short segments",
        ] {
            assert!(!maybe_contains_secret(source), "false positive: {source}");
        }
    }

    /// Pins the segment-length rule at its boundary and away from offset 0, where a
    /// subtraction/addition mix-up or a weakened `&&` would go unnoticed.
    #[test]
    fn jwt_detection_requires_both_segments_at_full_length() {
        let header = |len: usize| format!("eyJ{}", "a".repeat(len - 3));
        let payload = |len: usize| "b".repeat(len);
        let min = JWT_MIN_SEGMENT_BYTES;

        assert!(contains_jwt(&format!("{}.{}", header(min), payload(min))));
        assert!(!contains_jwt(&format!(
            "{}.{}",
            header(min - 1),
            payload(min)
        )));
        assert!(!contains_jwt(&format!(
            "{}.{}",
            header(min),
            payload(min - 1)
        )));
        assert!(
            !contains_jwt(&format!("{}.", header(min + 10))),
            "a long header followed by a dot and no payload"
        );
        assert!(
            !contains_jwt(&format!("{} {}", header(min + 10), payload(min))),
            "a long header without the dot"
        );

        // The same shapes far from the start of the content.
        let pad = "x ".repeat(40);
        assert!(contains_jwt(&format!(
            "{pad}{}.{}",
            header(min),
            payload(min)
        )));
        assert!(!contains_jwt(&format!(
            "{pad}{}.{}",
            header(min - 1),
            payload(min)
        )));
        assert!(!contains_jwt(&format!("{pad}eyJab.{}", payload(min + 5))));
        assert!(!contains_jwt(&format!("{pad}{}.ab", header(min + 5))));
    }

    #[test]
    fn max_file_size_is_ten_mebibytes() {
        assert_eq!(MAX_FILE_SIZE, 10_485_760);
        assert_eq!(BINARY_SNIFF_BYTES, 8192);
    }

    #[test]
    fn test_maybe_contains_secret_safe() {
        assert!(!maybe_contains_secret("fn main() { println!(\"Hello\"); }"));
        assert!(!maybe_contains_secret("SELECT * FROM users;"));
    }

    #[test]
    fn test_safe_canonicalize_within_root() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let subdir = root.join("subdir");
        fs::create_dir(&subdir).unwrap();
        let file = subdir.join("test.txt");
        fs::write(&file, "content").unwrap();

        let result = safe_canonicalize(&file, &root);
        assert!(result.is_ok());
        assert!(
            result
                .unwrap()
                .starts_with(dunce::canonicalize(&root).unwrap())
        );
    }

    #[test]
    fn test_safe_canonicalize_escapes_root() {
        let dir = tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();

        let outside_file = dir.path().join("outside.txt");
        fs::write(&outside_file, "content").unwrap();

        let result = safe_canonicalize(&outside_file, &root);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(err_msg.contains("escapes root"));
    }

    #[test]
    fn test_safe_canonicalize_nonexistent_path() {
        let dir = tempdir().unwrap();
        let root = dir.path().to_path_buf();
        let nonexistent = root.join("nonexistent.txt");

        let result = safe_canonicalize(&nonexistent, &root);
        assert!(result.is_err());
    }
}
