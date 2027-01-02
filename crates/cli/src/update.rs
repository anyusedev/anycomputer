//! `anycomputer update`: replace this executable with the one from the latest
//! release, after checking that it was signed with our two update keys for that
//! version. The app uses the same keys.

use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anycomputer_release::{KEYS, Latest, verify};
use anyhow::{Context, bail};
use semver::Version;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest wait for more data.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

pub async fn run() -> anyhow::Result<()> {
    let keys = KEYS.context("this build can't update itself, as it isn't from a release")?;
    // Found before replacing it, as Linux then calls this one deleted.
    let current_exe = std::env::current_exe()?.canonicalize()?;
    if let Some(cask) = homebrew_cask(&current_exe) {
        bail!("Homebrew installed this copy, so update it with: brew upgrade --cask {cask}");
    }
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

    let latest: Latest = get(&keys.latest_url()?).await.context("can't look for updates")?.json().await?;
    if latest.version <= current {
        println!("anycomputer {current} is the latest version.");
        return Ok(());
    }
    let platform = format!("cli-{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let package = latest.platforms.get(&platform).with_context(|| format!("there is no release for {platform}"))?;

    println!("Downloading anycomputer {}...", latest.version);
    let file = get(&package.url).await?.bytes().await?;
    verify(&file, package, keys, &package_name(), &latest.version)?;
    replace_executable(&current_exe, &unpack(&file)?)?;
    println!("Updated anycomputer from {current} to {}.", latest.version);
    // That version may have newer update keys, and only it can tell whether there
    // is a newer release signed with those. It can't go on forever, as every step
    // has to be to a higher version.
    let again = tokio::process::Command::new(&current_exe).arg("update").status().await;
    if !again.is_ok_and(|status| status.success()) {
        println!("Run `anycomputer update` again to see whether there is an even newer one.");
    }
    println!("Servers that are already running keep the old version until your MCP client starts them again.");
    Ok(())
}

/// The cask that this executable is from, if Homebrew installed it. Homebrew
/// wouldn't know about an update that it didn't install itself. It keeps the
/// files in <prefix>/Caskroom/<cask>/<version>.
fn homebrew_cask(current: &Path) -> Option<&str> {
    let cask = current.parent()?.parent()?;
    (cask.parent()?.file_name()? == "Caskroom").then(|| cask.file_name()?.to_str())?
}

/// The name that scripts/package.sh gives to the CLI for this system.
fn package_name() -> String {
    match std::env::consts::OS {
        "macos" => "anycomputer-cli-macos.tar.gz".into(),
        "windows" => format!("anycomputer-cli-windows-{}.exe", std::env::consts::ARCH),
        os => format!("anycomputer-cli-{os}-{}.tar.gz", std::env::consts::ARCH),
    }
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

/// `current` has to be the running one.
fn replace_executable(current: &Path, new: &[u8]) -> anyhow::Result<()> {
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
            move_over(&path, current)
        })();
        let _ = std::fs::remove_file(&path);
        result
    };
    replace().with_context(|| format!("can't replace {}", current.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_homebrew_cask() {
        for (path, cask) in [
            ("/opt/homebrew/Caskroom/anycomputer-cli/0.1.0/anycomputer", Some("anycomputer-cli")),
            ("/home/linuxbrew/.linuxbrew/Caskroom/anycomputer-cli/0.1.0/anycomputer", Some("anycomputer-cli")),
            ("/usr/local/bin/anycomputer", None),
            ("/anycomputer", None),
        ] {
            assert_eq!(homebrew_cask(Path::new(path)), cask, "{path}");
        }
    }
}
