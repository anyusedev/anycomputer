//! `anycomputer update`: replace this executable with the one from the latest
//! release, after checking that it was signed with our update key for that
//! version. The app uses the same key and the same `latest.json`.

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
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
    verify(&file, &package.signature, key, &package_name(), &latest.version)?;
    replace_this_executable(&unpack(&file)?)?;
    println!("Updated anycomputer from {current} to {}.", latest.version);
    println!("Servers that are already running keep the old version until your MCP client starts them again.");
    Ok(())
}

/// The name that scripts/package.sh gives to the CLI for this system.
fn package_name() -> String {
    match std::env::consts::OS {
        "macos" => "anycomputer-cli-macos.tar.gz".into(),
        "windows" => format!("anycomputer-cli-windows-{}.exe", std::env::consts::ARCH),
        os => format!("anycomputer-cli-{os}-{}.tar.gz", std::env::consts::ARCH),
    }
}

/// Check that the file was signed with our key, as this package of this version.
/// Otherwise someone could offer an old release or the wrong package, with its
/// real signature.
fn verify(file: &[u8], signature: &str, key: &str, name: &str, version: &Version) -> anyhow::Result<()> {
    let text = |base64: &str| anyhow::Ok(String::from_utf8(STANDARD.decode(base64)?)?);
    let key = PublicKey::decode(&text(key)?)?;
    let signature = Signature::decode(&text(signature)?)?;
    key.verify(file, &signature, false).context("the download isn't signed by anycomputer, so it was not installed")?;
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

/// `current` has to be the real path, not a symbolic link to it.
#[cfg(unix)]
fn move_over(new: &Path, current: &Path) -> std::io::Result<()> {
    std::fs::rename(new, current)
}

/// Windows doesn't let go of an executable that is running, so that takes a
/// few more steps.
#[cfg(windows)]
fn move_over(new: &Path, _current: &Path) -> std::io::Result<()> {
    self_replace::self_replace(new)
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
            move_over(&path, &current)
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
    // `tauri signer sign --app-version 1.2.3`, which signed a file with "new\n".
    const NAME: &str = "anycomputer-cli-test.tar.gz";
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEFGMzQ2RkJGQTExRkFBQUQKUldTdHFoK2h2MjgwcjJFcWNPMi9ha0x0VVBDMFlEbklHMHU4M3BFUTR2QjBaY2JQNzhoUGRYaTkK";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTdHFoK2h2MjgwcjJZWTRCWmRHaURjbk1DU2Q3Z2ZZdXlJRCtJeUZ6OWN3Yk5Lb0F4T2ltOS9pdVIwWWo1bWdoVkJtL2tFdEhIMVFIOERDT3FVMThWbnVtYlI2Q21qM0FNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4ODQyNDEzCWZpbGU6YW55Y29tcHV0ZXItY2xpLXRlc3QudGFyLmd6CXZlcnNpb246MS4yLjMKOFBwdnRlY0xOOVhoT3k5WkE0SG1KK21VMGFtZndEQmVla1pMZGs3S25aUzlWTmpQdTlXQkpKcWNTa3gzVXpWKzJrSmpibmFDSC9pNDNOOW8xSyt3QXc9PQo=";

    #[test]
    fn accepts_only_the_right_file_and_version() {
        let version = Version::new(1, 2, 3);
        verify(b"new\n", SIGNATURE, KEY, NAME, &version).unwrap();

        let error = verify(b"bad\n", SIGNATURE, KEY, NAME, &version).unwrap_err();
        assert!(error.to_string().contains("isn't signed by anycomputer"), "{error}");
        let error = verify(b"new\n", SIGNATURE, KEY, NAME, &Version::new(1, 2, 4)).unwrap_err();
        assert!(error.to_string().contains("so it was not installed"), "{error}");
        let error = verify(b"new\n", SIGNATURE, KEY, "another.tar.gz", &version).unwrap_err();
        assert!(error.to_string().contains("signed as anycomputer-cli-test.tar.gz 1.2.3"), "{error}");
    }
}
