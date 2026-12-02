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

/// Names whose assignment to a credential-shaped value marks a secret (lowercase).
const SECRET_NAMES: [&str; 5] = [
    "private_key",
    "secret_key",
    "secret-key",
    "aws_secret_access_key",
    "aws_access_key_id",
];

/// How far past a secret name, on the same line, an assigned value is looked for.
const SECRET_VALUE_WINDOW_BYTES: usize = 120;

/// Shortest value accepted as credential-shaped.
const SECRET_VALUE_MIN_BYTES: usize = 20;

/// Shortest segment (between `_`, `-` and `/`) a credential-shaped value must contain, so that
/// identifiers such as `cosign_private_key_b64` or paths such as `doc/man3/x509v3_config` are
/// not taken for random key material.
const SECRET_VALUE_MIN_SEGMENT_BYTES: usize = 12;

/// Light heuristic to skip obvious secrets before printing them.
///
/// Private keys are matched by their armor header: PKCS#8 (`-----BEGIN PRIVATE KEY-----`),
/// encrypted PKCS#8, PKCS#1 RSA, SEC1 EC, DSA, OpenSSH, and PGP private key blocks. Public
/// keys and certificates are not secrets and are not matched.
///
/// JSON Web Tokens are matched by shape (`eyJ` + base64url + `.` + base64url, case-sensitive)
/// rather than by the bare `eyj` substring, which also occurs in identifiers such as
/// `keyJson` or `surveyJs`.
///
/// AWS access key ids are matched by shape (`AKIA`/`ASIA` + 16 uppercase letters or digits).
///
/// A secret name (`private_key`, `secret_key`, `aws_secret_access_key`, ...) or an
/// `Authorization: Bearer` header counts only when it is given a credential-shaped value: a
/// run of at least 20 base64/hex characters with a letter, a digit and a 12-character segment.
/// Merely naming one (`EC_KEY_get0_private_key(key)`, `"Authorization: Bearer ${TOKEN}"`,
/// `let private_key = load()?`) is common in crypto code, HTTP clients and their tests, and
/// used to withhold those files.
pub fn maybe_contains_secret(content: &str) -> bool {
    let lower = content.to_ascii_lowercase();
    contains_private_key_header(&lower)
        || contains_jwt(content)
        || contains_aws_access_key_id(content)
        || contains_bearer_credential(&lower)
        || SECRET_NAMES
            .iter()
            .any(|name| contains_assigned_secret(&lower, name))
}

/// Whether a byte can be part of a credential-shaped value (lowercased base64, base64url, hex).
fn is_value_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'=' | b'_' | b'-')
}

/// Whether `value` (a run of [`is_value_byte`]s) looks like key material rather than a word,
/// identifier or path.
fn is_credential_shaped(value: &[u8]) -> bool {
    value.len() >= SECRET_VALUE_MIN_BYTES
        && value.iter().any(u8::is_ascii_digit)
        && value.iter().any(u8::is_ascii_alphabetic)
        && value
            .split(|byte| matches!(byte, b'_' | b'-' | b'/'))
            .any(|segment| segment.len() >= SECRET_VALUE_MIN_SEGMENT_BYTES)
}

/// Whether `bytes`, from `start`, has an `=` or `:` before the end of the line (within
/// [`SECRET_VALUE_WINDOW_BYTES`]) followed by a credential-shaped value that is not a call or a
/// path into a module (`name(`, `name::`).
fn has_assigned_value(bytes: &[u8], start: usize) -> bool {
    let line = bytes.get(start..).unwrap_or_default();
    let line = line.split(|byte| *byte == b'\n').next().unwrap_or_default();
    let window = line.get(..SECRET_VALUE_WINDOW_BYTES).unwrap_or(line);
    let Some(assign) = window.iter().position(|byte| matches!(byte, b'=' | b':')) else {
        return false;
    };
    let rest = window.get(assign + 1..).unwrap_or_default();
    let mut index = 0;
    while let Some(offset) = rest
        .get(index..)
        .and_then(|tail| tail.iter().position(|byte| is_value_byte(*byte)))
    {
        let value_start = index + offset;
        let tail = rest.get(value_start..).unwrap_or_default();
        let len = tail.iter().take_while(|byte| is_value_byte(**byte)).count();
        let value = tail.get(..len).unwrap_or_default();
        let after = tail.get(len..).unwrap_or_default();
        let is_code = after.first() == Some(&b'(') || after.starts_with(b"::");
        if !is_code && is_credential_shaped(value) {
            return true;
        }
        index = value_start + len.max(1);
    }
    false
}

/// Whether lowercased `lower` assigns a credential-shaped value to `name` (or to an identifier
/// containing it, such as `cosign_private_key_b64`) on the same line.
fn contains_assigned_secret(lower: &str, name: &str) -> bool {
    let bytes = lower.as_bytes();
    lower.match_indices(name).any(|(start, _)| {
        let after_name = start + name.len();
        let suffix = bytes
            .get(after_name..)
            .unwrap_or_default()
            .iter()
            .take_while(|byte| byte.is_ascii_alphanumeric() || **byte == b'_')
            .count();
        let end = after_name + suffix;
        bytes.get(end) != Some(&b'(') && has_assigned_value(bytes, end)
    })
}

/// Whether lowercased `lower` has an `authorization: bearer` header with a credential-shaped
/// token rather than a placeholder (`${TOKEN}`, `%s`, `secret`).
fn contains_bearer_credential(lower: &str) -> bool {
    const HEADER: &str = "authorization: bearer";
    let bytes = lower.as_bytes();
    lower.match_indices(HEADER).any(|(start, _)| {
        let tail = bytes.get(start + HEADER.len()..).unwrap_or_default();
        let blanks = tail
            .iter()
            .take_while(|byte| matches!(byte, b' ' | b'\t'))
            .count();
        let tail = tail.get(blanks..).unwrap_or_default();
        let len = tail.iter().take_while(|byte| is_value_byte(**byte)).count();
        blanks > 0 && is_credential_shaped(tail.get(..len).unwrap_or_default())
    })
}

/// Whether `content` contains an AWS access key id (`AKIA` or `ASIA` + 16 of `A-Z0-9`, not
/// inside a longer word).
fn contains_aws_access_key_id(content: &str) -> bool {
    const ID_BYTES: usize = 20;
    let bytes = content.as_bytes();
    let is_id_byte = |byte: &u8| byte.is_ascii_uppercase() || byte.is_ascii_digit();
    ["AKIA", "ASIA"].iter().any(|prefix| {
        content.match_indices(prefix).any(|(start, _)| {
            let before_ok = start
                .checked_sub(1)
                .and_then(|prev| bytes.get(prev))
                .is_none_or(|byte| !byte.is_ascii_alphanumeric());
            let run = bytes
                .get(start..)
                .unwrap_or_default()
                .iter()
                .take_while(|byte| is_id_byte(byte))
                .count();
            before_ok && run == ID_BYTES
        })
    })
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
    fn assigned_credentials_are_secrets() {
        for source in [
            "aws_secret_access_key=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            "const AWS_SECRET_ACCESS_KEY: &str = \"wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY\";",
            "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE",
            "key = 'AKIAIOSFODNN7EXAMPLE'",
            "SECRET_KEY = 'django-insecure-8f3k2j1h9g8f7d6s5a4'",
            "secret-key=Zk3qP9vX2mL8nR4tW7yB1cD6",
            "PRIVATE_KEY=0x4c0883a69102937d6231471b5dbb6204fe5129617082792ae468d01a3f362318",
            "COSIGN_PRIVATE_KEY_B64: \"LS0tLS1CRUdJTiBFTkNSWVBURUQgQ09TSUdO\"",
            "curl -H \"Authorization: Bearer ghp_1a2b3c4d5e6f7g8h9i0jklmnopqrstuv\" url",
            "token = \"eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig\"",
        ] {
            assert!(maybe_contains_secret(source), "missed: {source}");
        }
    }

    #[test]
    fn naming_a_secret_without_a_credential_is_not_a_secret() {
        for source in [
            "let private_key = PrivateKeyDer::Pkcs8(der);",
            "if (!TEST_ptr(priv = EC_KEY_get0_private_key(eckey1)))",
            "private_key: key_material.private_key_pem,",
            "required: COSIGN_PRIVATE_KEY_B64 (see docs)",
            ": \"${COSIGN_PRIVATE_KEY_B64:?cosign_private_key_b64 is required in key mode}\"",
            "AWS_SECRET_ACCESS_KEY: ${{ secrets.ci_artifacts_secret_access_key }}",
            "aws_secret_access_key=123",
            "secret_key=mykey",
            "curl -H \"Authorization: Bearer ${TOKEN}\" url",
            "GET / HTTP/1.1\\r\\nAuthorization: Bearer secret\\r\\n",
            "printf 'Authorization: Bearer %s\\n' \"$api_token\"",
            "private_key.html: doc/man3/EVP_PKEY_get_private_key.pod",
            "PAKIAIOSFODNN7EXAMPLE and AKIAIOSFODNN7EXAMPLEX",
        ] {
            assert!(!maybe_contains_secret(source), "false positive: {source}");
        }
    }

    #[test]
    fn a_credential_is_only_looked_for_on_the_same_line() {
        assert!(!maybe_contains_secret(
            "private_key:\nwJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        ));
        assert!(!maybe_contains_secret(&format!(
            "private_key = {}wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
            " ".repeat(SECRET_VALUE_WINDOW_BYTES)
        )));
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
