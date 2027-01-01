//! `anycomputer update`: replace this executable with the one from the latest
//! release, after checking that it was signed with our update key for that
//! version. The app uses the same key and the same `latest.json`.

use std::collections::HashMap;
use std::io::Write;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::Deserialize;

/// The public half of the update key. Only release builds have it.
const KEY: Option<&str> = option_env!("ANYCOMPUTER_UPDATE_KEY");
/// scripts/test-update.sh sets another address.
const LATEST: &str = match option_env!("ANYCOMPUTER_UPDATE_URL") {
    Some(url) => url,
    None => "https://github.com/anyusedev/anycomputer/releases/latest/download/latest.json",
};
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest wait for more data.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
struct Latest {
    version: Version,
    platforms: HashMap<String, Package>,
}

#[derive(Deserialize)]
struct Package {
    url: String,
    signature: String,
}

pub async fn run() -> anyhow::Result<()> {
    let key = KEY.context("this build can't update itself, as it isn't from a release")?;
    let current: Version = env!("CARGO_PKG_VERSION").parse()?;

    // Fails only if there is one already. The downloads are public, so they
    // don't need the post-quantum algorithms that this provider lacks; the one
    // that has them needs more tools to build.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = reqwest::Client::builder()
        .user_agent("anycomputer-cli")
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()?;
    let get = async |url: &str| client.get(url).send().await?.error_for_status();

    let latest: Latest = get(LATEST).await.context("can't look for updates")?.json().await?;
    if latest.version <= current {
        println!("anycomputer {current} is the latest version.");
        return Ok(());
    }
    let platform = format!("cli-{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let package = latest.platforms.get(&platform).with_context(|| format!("there is no release for {platform}"))?;

    println!("Downloading anycomputer {}...", latest.version);
    let file = get(&package.url).await?.bytes().await?;
    verify(&file, &package.signature, key, &latest.version)?;
    replace_this_executable(&unpack(&file)?)?;
    println!("Updated anycomputer from {current} to {}.", latest.version);
    println!("Servers that are already running keep the old version until your MCP client starts them again.");
    Ok(())
}

/// Check that the file was signed with our key, for this version. Without the
/// version, someone could offer an old release, with its real signature, as new.
fn verify(file: &[u8], signature: &str, key: &str, version: &Version) -> anyhow::Result<()> {
    let text = |base64: &str| anyhow::Ok(String::from_utf8(STANDARD.decode(base64)?)?);
    let key = PublicKey::decode(&text(key)?)?;
    let signature = Signature::decode(&text(signature)?)?;
    key.verify(file, &signature, false).context("the download isn't signed by anycomputer, so it was not installed")?;
    // The signature covers this comment: "timestamp:...\tfile:...\tversion:1.2.3".
    let signed = signature.trusted_comment().split('\t').find_map(|field| field.strip_prefix("version:"));
    ensure!(
        signed.and_then(|v| v.parse().ok()).as_ref() == Some(version),
        "the download is signed for version {}, not {version}, so it was not installed",
        signed.unwrap_or("(none)")
    );
    Ok(())
}

/// The executable is in a .tar.gz, which keeps its permissions for people who
/// download it by hand.
#[cfg(unix)]
fn unpack(file: &[u8]) -> anyhow::Result<Vec<u8>> {
    use std::io::Read;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path()?.as_os_str() == "anycomputer" {
            let mut executable = Vec::new();
            entry.read_to_end(&mut executable)?;
            return Ok(executable);
        }
    }
    bail!("the download has no anycomputer in it")
}

#[cfg(windows)]
fn unpack(file: &[u8]) -> anyhow::Result<Vec<u8>> {
    if !file.starts_with(b"MZ") {
        bail!("the download isn't an executable");
    }
    Ok(file.to_vec())
}

fn replace_this_executable(new: &[u8]) -> anyhow::Result<()> {
    let current = std::env::current_exe()?.canonicalize()?;
    let replace = || -> std::io::Result<()> {
        // Next to the old one, where only those who may replace it can write.
        let path = current.with_extension(format!("new-{}", std::process::id()));
        let result = (|| {
            let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            file.write_all(new)?;
            file.sync_all()?;
            drop(file);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
            }
            self_replace::self_replace(&path)
        })();
        let _ = std::fs::remove_file(&path);
        result
    };
    replace().with_context(|| format!("can't replace {}", current.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Made for this test with `tauri signer generate` and
    // `tauri signer sign --app-version 1.2.3`, which signed the file "new\n".
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDRBNDNCOEQwRkM4ODgwODMKUldTRGdJajgwTGhEU205RXljdzhlY2g2dHZ5UGx0QUlZSFhuRXhhbjBoZnhYMWhNNy9YZlhWbXIK";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTRGdJajgwTGhEU2xYNUtnY09mWW1KWTdrb2ZiV3djVzE2NzJnTzcrVXhMUjhFQVZsKytTTWY1OGhlSDdNSzRpczRSNmNocGNUS2dWUnV6elhoQXh6MElPOGFVcTZDcGdFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4ODQxMTY3CWZpbGU6Zgl2ZXJzaW9uOjEuMi4zClA4NWhMWFY4WUQ5SEhIb3RIMUM3b0U4VGJlSmYrYlJLUzB4UFY0ekJSWDNnY3JoWERpK3dnNFE1S2NleFp5YnZ3TlliNXJyaVZLSmVTL1dpcW5RRENnPT0K";

    #[test]
    fn accepts_only_our_file_for_the_announced_version() {
        let version = Version::new(1, 2, 3);
        verify(b"new\n", SIGNATURE, KEY, &version).unwrap();

        let error = verify(b"bad\n", SIGNATURE, KEY, &version).unwrap_err();
        assert!(error.to_string().contains("isn't signed by anycomputer"), "{error}");
        let error = verify(b"new\n", SIGNATURE, KEY, &Version::new(1, 2, 4)).unwrap_err();
        assert!(error.to_string().contains("signed for version 1.2.3, not 1.2.4"), "{error}");
    }
}
