//! Checks that a package is from an anycomputer release, for the app and for
//! `anycomputer update`.
//!
//! Every package has two signatures, and both have to be valid. Ed25519 has
//! been studied for long, but a large quantum computer could forge it. SLH-DSA
//! withstands that, but its code is young. Whoever wants to forge an update has
//! to break both.
//!
//! The keys can change. Each pair of keys has its own file on the latest release
//! that says what to update to. For older keys, that stays the release that was
//! the last to be signed with them, and the first to know the next ones. So a
//! copy that missed it installs that one first, and then the latest.

use std::collections::HashMap;

use anyhow::{Context, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;

/// The public halves of the two update keys. Only release builds have them, see
/// scripts/update-keys-lib.sh.
pub const KEYS: Option<Keys> = match option_env!("ANYCOMPUTER_PUBLIC_KEYS") {
    Some(keys) => Some(Keys::parse(keys)),
    None => None,
};
/// How long a key is, of either kind.
const KEY_LENGTH: usize = 56;

/// As minisign prints them.
#[derive(Clone, Copy)]
pub struct Keys<'a> {
    ed25519: &'a str,
    post_quantum: &'a str,
}

impl<'a> Keys<'a> {
    /// A build with anything else than two keys fails, rather than one that
    /// can't update itself.
    const fn parse(keys: &'a str) -> Self {
        let bytes = keys.as_bytes();
        let (first, second) = (0, KEY_LENGTH + 1);
        assert!(
            bytes.len() == 2 * KEY_LENGTH + 1
                && bytes[KEY_LENGTH] == b' '
                // How keys of each kind start.
                && (bytes[first] == b'R' && bytes[first + 1] == b'W')
                && (bytes[second] == b'U' && bytes[second + 1] == b'0'),
            "ANYCOMPUTER_PUBLIC_KEYS has to be an Ed25519 key, a space and an SLH-DSA key"
        );
        Self { ed25519: keys.split_at(KEY_LENGTH).0, post_quantum: keys.split_at(second).1 }
    }

    /// The first key the way that Tauri's updater wants it.
    pub fn for_tauri(&self) -> String {
        STANDARD.encode(format!("untrusted comment: minisign public key\n{}\n", self.ed25519))
    }

    /// Where to look for updates that are signed with these keys.
    /// scripts/test-update.sh sets another folder.
    pub fn latest_url(&self) -> anyhow::Result<String> {
        let folder = option_env!("ANYCOMPUTER_UPDATE_URL")
            .unwrap_or("https://github.com/anyusedev/anycomputer/releases/latest/download");
        Ok(format!("{folder}/{}", self.latest_name()?))
    }

    /// The same as in scripts/update-keys-lib.sh.
    fn latest_name(&self) -> anyhow::Result<String> {
        let id = |key: &str| {
            let key = STANDARD.decode(key)?;
            let id = key.get(2..10).context("an update key is too short")?;
            anyhow::Ok(id.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
        };
        Ok(format!("latest-{}-{}.json", id(self.ed25519)?, id(self.post_quantum)?))
    }
}

/// What is known about a release.
#[derive(Deserialize)]
pub struct Latest {
    pub version: Version,
    pub platforms: HashMap<String, Package>,
}

/// One package of a release.
#[derive(Deserialize)]
pub struct Package {
    pub url: String,
    /// By the Ed25519 key. In base64 once more, as Tauri wants it.
    pub signature: String,
    /// By the SLH-DSA key.
    #[serde(default)]
    pub post_quantum_signature: String,
}

/// Check that the file was signed with both of our keys, as this package of
/// this version. Otherwise someone could offer an old release or the wrong
/// package, with its real signatures.
pub fn verify(file: &[u8], package: &Package, keys: Keys, name: &str, version: &Version) -> anyhow::Result<()> {
    let text = |base64: &str| anyhow::Ok(String::from_utf8(STANDARD.decode(base64)?)?);
    let signature = text(&package.signature).context(NOT_SIGNED)?;
    verify_one(file, &signature, keys.ed25519, b"Ed", name, version)?;
    verify_one(file, &package.post_quantum_signature, keys.post_quantum, b"SL", name, version)
}

const NOT_SIGNED: &str = "the download isn't signed by anycomputer, so it was not installed";

/// `algorithm` is how minisign marks its keys. A key only accepts signatures of
/// its own kind, so checking the key is enough.
fn verify_one(
    file: &[u8],
    signature: &str,
    key: &str,
    algorithm: &[u8; 2],
    name: &str,
    version: &Version,
) -> anyhow::Result<()> {
    ensure!(STANDARD.decode(key)?.starts_with(algorithm), "an update key is of the wrong kind");
    let key = PublicKey::from_base64(key)?;
    let signature = Signature::decode(signature).context(NOT_SIGNED)?;
    key.verify(file, &signature, false).context(NOT_SIGNED)?;
    // The signature covers this comment: "timestamp:...\tfile:...\tversion:1.2.3".
    let signed = |field: &str| {
        let comment = signature.trusted_comment();
        comment.split('\t').find_map(|f| f.strip_prefix(field)).unwrap_or("(none)").to_string()
    };
    let (signed_name, signed_version) = (signed("file:"), signed("version:"));
    ensure!(
        signed_name == name && signed_version.parse().ok().as_ref() == Some(version),
        "the download is signed as {signed_name} {signed_version}, not {name} {version}, so it was not installed"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made with throwaway keys, by signing a file with "new\n" the way that
    // scripts/sign-packages.sh does.
    const FILE: &[u8] = b"new\n";
    const NAME: &str = "anycomputer-cli-test.tar.gz";
    const VERSION: Version = Version::new(1, 2, 3);
    const ED25519_KEY: &str = "RWTuPkbvEqsJZYNaSxd1jUA8fd9FQWZTYY5l6L9/CWeGayhKuQuVHQUa";
    const POST_QUANTUM_KEY: &str = "U0xTwmZdysY8vuBDkjYEmM96xpVTrex/DLVC3ieXKOPfssUSlqUh8rvS";
    const TEST_KEYS: Keys = Keys { ed25519: ED25519_KEY, post_quantum: POST_QUANTUM_KEY };
    const ED25519: &str = include_str!("../testdata/new.minisig");
    const POST_QUANTUM: &str = include_str!("../testdata/new.minisig2");

    fn check(file: &[u8], ed25519: &str, post_quantum: &str, name: &str, version: &Version) -> Result<(), String> {
        let package = Package {
            url: String::new(),
            signature: STANDARD.encode(ed25519),
            post_quantum_signature: post_quantum.into(),
        };
        verify(file, &package, TEST_KEYS, name, version).map_err(|e| e.to_string())
    }

    #[test]
    fn accepts_only_the_right_file_name_and_version() {
        check(FILE, ED25519, POST_QUANTUM, NAME, &VERSION).unwrap();

        assert_eq!(check(b"bad\n", ED25519, POST_QUANTUM, NAME, &VERSION).unwrap_err(), NOT_SIGNED);
        let error = check(FILE, ED25519, POST_QUANTUM, NAME, &Version::new(1, 2, 4)).unwrap_err();
        assert!(error.contains("signed as anycomputer-cli-test.tar.gz 1.2.3"), "{error}");
        let error = check(FILE, ED25519, POST_QUANTUM, "another.tar.gz", &VERSION).unwrap_err();
        assert!(error.contains("signed as anycomputer-cli-test.tar.gz 1.2.3"), "{error}");
    }

    #[test]
    fn one_valid_signature_is_not_enough() {
        let changed = |signature: &str| signature.replace("version:1.2.3", "version:1.2.4");
        for (ed25519, post_quantum) in [
            (ED25519, ""),
            ("", POST_QUANTUM),
            // Each in the place of the other.
            (ED25519, ED25519),
            (POST_QUANTUM, POST_QUANTUM),
            (POST_QUANTUM, ED25519),
            (ED25519, &changed(POST_QUANTUM)),
            (&changed(ED25519), POST_QUANTUM),
        ] {
            assert_eq!(check(FILE, ed25519, post_quantum, NAME, &VERSION).unwrap_err(), NOT_SIGNED);
        }
    }

    #[test]
    fn both_signatures_have_to_name_the_package_and_version() {
        for (ed25519, post_quantum, signed_as) in [
            (ED25519, include_str!("../testdata/old-version.minisig2"), "anycomputer-cli-test.tar.gz 1.2.2"),
            (ED25519, include_str!("../testdata/other-name.minisig2"), "another.tar.gz 1.2.3"),
            (include_str!("../testdata/old-version.minisig"), POST_QUANTUM, "anycomputer-cli-test.tar.gz 1.2.2"),
        ] {
            let error = check(FILE, ed25519, post_quantum, NAME, &VERSION).unwrap_err();
            assert!(error.contains(signed_as), "{error}");
        }
    }

    #[test]
    fn each_pair_of_keys_has_its_own_file() {
        assert_eq!(TEST_KEYS.latest_name().unwrap(), "latest-ee3e46ef12ab0965-53c2665dcac63cbe.json");
    }

    #[test]
    fn a_build_needs_one_key_of_each_kind() {
        let works = |keys: String| std::panic::catch_unwind(|| _ = Keys::parse(&keys)).is_ok();
        assert!(works(format!("{ED25519_KEY} {POST_QUANTUM_KEY}")));
        for (first, second) in
            [(POST_QUANTUM_KEY, ED25519_KEY), (ED25519_KEY, ED25519_KEY), (POST_QUANTUM_KEY, POST_QUANTUM_KEY)]
        {
            assert!(!works(format!("{first} {second}")));
        }
        assert!(!works(ED25519_KEY.into()));
        assert!(!works(String::new()));
    }

    /// Or a build with the same key twice would only check one algorithm.
    #[test]
    fn the_keys_have_to_be_of_different_kinds() {
        let package = || Package {
            url: String::new(),
            signature: STANDARD.encode(ED25519),
            post_quantum_signature: ED25519.into(),
        };
        let keys = Keys { ed25519: ED25519_KEY, post_quantum: ED25519_KEY };
        let error = verify(FILE, &package(), keys, NAME, &VERSION).unwrap_err();
        assert!(error.to_string().contains("wrong kind"), "{error}");
        let keys = Keys { ed25519: POST_QUANTUM_KEY, post_quantum: POST_QUANTUM_KEY };
        let error = verify(FILE, &package(), keys, NAME, &VERSION).unwrap_err();
        assert!(error.to_string().contains("wrong kind"), "{error}");
    }
}
