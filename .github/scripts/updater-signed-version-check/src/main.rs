use base64::Engine;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use std::{env, fs, process};

fn fail(message: impl std::fmt::Display) -> ! {
    eprintln!("updater signed-version check failed: {message}");
    process::exit(1);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        fail("usage: updater-signed-version-check <archive> <signature> <public-key> <announced-version>");
    }
    let archive = fs::read(&args[1]).unwrap_or_else(|error| fail(error));
    let encoded_signature = fs::read_to_string(&args[2]).unwrap_or_else(|error| fail(error));
    let encoded_public_key = args[3].trim();
    let announced = args[4].trim();
    if archive.is_empty() || encoded_signature.trim().is_empty() || encoded_public_key.is_empty() {
        fail("archive, signature and public key must be present and non-empty");
    }

    // Tauri updater 2.14.1 base64-decodes both values, verifies the Minisign package signature
    // (including the global signature over the trusted comment), then reads the version field.
    let signature_text = base64::engine::general_purpose::STANDARD
        .decode(encoded_signature.trim())
        .unwrap_or_else(|error| fail(error));
    let signature_text = std::str::from_utf8(&signature_text).unwrap_or_else(|error| fail(error));
    let public_key_text = base64::engine::general_purpose::STANDARD
        .decode(encoded_public_key)
        .unwrap_or_else(|error| fail(error));
    let public_key_text = std::str::from_utf8(&public_key_text).unwrap_or_else(|error| fail(error));

    let public_key = PublicKey::decode(public_key_text).unwrap_or_else(|error| fail(error));
    let signature = Signature::decode(signature_text).unwrap_or_else(|error| fail(error));
    public_key
        .verify(&archive, &signature, true)
        .unwrap_or_else(|error| fail(error));

    // The trusted comment is usable only after cryptographic verification above.
    let signed = signed_version(signature.trusted_comment())
        .unwrap_or_else(|| fail("signature has no signed version (requireSignedVersion is true)"));
    if !versions_match(signed, announced) {
        fail(format!("signed version {signed} does not match announced version {announced}"));
    }
    println!("Verified updater artifact signature and signed version {announced}.");
}

fn signed_version(trusted_comment: &str) -> Option<&str> {
    trusted_comment
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
}

// Mirrors tauri-plugin-updater 2.14.1's semver comparison and literal fallback.
fn versions_match(signed: &str, announced: &str) -> bool {
    match (
        Version::parse(signed.trim_start_matches('v')),
        Version::parse(announced.trim_start_matches('v')),
    ) {
        (Ok(signed), Ok(announced)) => signed == announced,
        _ => signed == announced,
    }
}

#[cfg(test)]
mod tests {
    use super::{signed_version, versions_match};

    #[test]
    fn extracts_version_from_trusted_comment_fields() {
        assert_eq!(signed_version("timestamp:1\tfile:bundle.tar.gz\tversion:1.2.3"), Some("1.2.3"));
        assert_eq!(signed_version("timestamp:1\tfile:bundle.tar.gz"), None);
    }

    #[test]
    fn compares_versions_like_updater_2141() {
        assert!(versions_match("1.2.3", "v1.2.3"));
        assert!(!versions_match("1.2.3", "1.2.4"));
        assert!(versions_match("nightly", "nightly"));
        assert!(!versions_match("nightly", "stable"));
    }
}
