//! Installs audible-cli for when there isn't a copy on this computer already. No Tauri in here,
//! so it can be tested on its own.
//!
//! uv (https://github.com/astral-sh/uv) does the installing, with a Python of its own. The
//! ready-made copies on audible-cli's releases page can't be used: they hold an old version of
//! the audible library, and Audible refuses every download to a sign-in made with one of those.

use crate::audible;
use crate::engine::{self, Progress, Res};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

/// What PyPI says about the newest uv. Its "wheels" are zips with the program inside.
pub const LATEST: &str = "https://pypi.org/pypi/uv/json";
/// 0.13.1 is the first audible library that signs in the way Audible now expects.
const PACKAGE: &str = "audible-cli>=0.6.0";
const LIBRARY: &str = "audible>=0.13.1";
/// The real thing is tens of megabytes. Well past that, something is wrong.
const TOO_BIG: u64 = 500_000_000;

/// What the name of uv's download for this kind of computer contains, and how it ends.
fn wheel_name(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("windows", "x86_64") => ("-win_", "_amd64.whl"),
        ("windows", "aarch64") => ("-win_", "_arm64.whl"),
        ("macos", "aarch64") => ("-macosx_", "_arm64.whl"),
        ("macos", "x86_64") => ("-macosx_", "_x86_64.whl"),
        ("linux", "x86_64") => ("-manylinux", "_x86_64.whl"),
        ("linux", "aarch64") => ("-manylinux", "_aarch64.whl"),
        _ => return None,
    })
}

struct Asset {
    url: String,
    /// SHA-256 in lower-case hex.
    sha256: String,
    size: u64,
}

fn find_asset(release: &serde_json::Value, (has, end): (&str, &str)) -> Res<Asset> {
    let asset = release["urls"]
        .as_array()
        .and_then(|all| all.iter().find(|a| a["filename"].as_str().is_some_and(|n| n.contains(has) && n.ends_with(end))))
        .ok_or("PyPI has no uv for this kind of computer")?;
    let sha256 = asset["digests"]["sha256"]
        .as_str()
        .filter(|d| d.len() == 64)
        .ok_or("PyPI gave no checksum for uv, so the download can't be checked")?;
    Ok(Asset {
        url: asset["url"].as_str().ok_or("PyPI gave no address for uv")?.to_string(),
        sha256: sha256.to_lowercase(),
        size: asset["size"].as_u64().unwrap_or(0),
    })
}

pub(crate) fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        )
        .user_agent(env!("CARGO_PKG_NAME"))
        .timeout_connect(Some(Duration::from_secs(30)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(15 * 60)))
        .build()
        .into()
}

/// Saves the download and returns its SHA-256.
fn download(agent: &ureq::Agent, asset: &Asset, to: &mut File, report: &dyn Fn(Progress)) -> Res<String> {
    let failed = |e: &dyn std::fmt::Display| format!("Couldn't download uv: {e}");
    let mut response = agent.get(&asset.url).call().map_err(|e| failed(&e))?;
    let mut body = response.body_mut().as_reader().take(TOO_BIG);
    let mut hash = Sha256::new();
    let mut buf = vec![0; 256 * 1024];
    let mut done = 0;
    loop {
        report(Progress { stage: "download", done: done as f64, total: asset.size as f64 });
        let n = body.read(&mut buf).map_err(|e| failed(&e))?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        to.write_all(&buf[..n]).map_err(|e| failed(&e))?;
        done += n as u64;
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Where a file in the zip goes, or None if its name would lead outside `dir`.
/// Zips made by Windows PowerShell have backslashes in their names, so those count as slashes.
fn place(dir: &Path, name: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    for part in name.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." || part.contains(':') {
            return None;
        }
        path.push(part);
    }
    Some(path)
}

fn unpack(zip: impl Read + Seek, dir: &Path) -> Res<()> {
    let failed = |e: &dyn std::fmt::Display| format!("Couldn't unpack uv: {e}");
    let mut zip = zip::ZipArchive::new(zip).map_err(|e| failed(&e))?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| failed(&e))?;
        let name = entry.name().map_err(|e| failed(&e))?.into_owned();
        let to = place(dir, &name).ok_or_else(|| failed(&format!("unexpected file name {name}")))?;
        if name.ends_with(['/', '\\']) {
            fs::create_dir_all(&to).map_err(|e| failed(&e))?;
            continue;
        }
        fs::create_dir_all(to.parent().unwrap_or(dir)).map_err(|e| failed(&e))?;
        let mut file = File::create(&to).map_err(|e| failed(&e))?;
        io::copy(&mut entry, &mut file).map_err(|e| failed(&e))?;
        #[cfg(unix)]
        if entry.unix_mode().is_some_and(|m| m & 0o111 != 0) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&to, fs::Permissions::from_mode(0o755)).map_err(|e| failed(&e))?;
        }
    }
    Ok(())
}

/// Removes an earlier copy, whether or not it works.
fn clear(dir: &Path) -> Res<()> {
    let mut tries = 0;
    while dir.exists() {
        match fs::remove_dir_all(dir) {
            Ok(()) => break,
            // A virus scanner can hold on to files for a moment.
            Err(_) if tries < 10 => tries += 1,
            Err(e) => return Err(format!("Couldn't replace the copy of audible-cli in {}: {e}", dir.display())),
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

/// Has uv put audible-cli and a Python for it in `dir`. `cache` can be thrown away afterwards.
fn run_uv(uv: &Path, dir: &Path, cache: &Path) -> Res<()> {
    let out = engine::command(uv)
        .args(["tool", "install", "--no-config", "--managed-python", "--python", "3.13", PACKAGE, "--with", LIBRARY])
        .env("UV_TOOL_DIR", dir.join("tools"))
        .env("UV_TOOL_BIN_DIR", dir.join("bin"))
        .env("UV_PYTHON_INSTALL_DIR", dir.join("python"))
        .env("UV_CACHE_DIR", cache)
        // This Python is only for audible-cli, so Windows isn't told about it.
        .env("UV_PYTHON_INSTALL_REGISTRY", "0")
        .env("UV_PYTHON_INSTALL_BIN", "0")
        // Trust what the computer trusts, for virus scanners and offices that inspect traffic.
        .env("UV_SYSTEM_CERTS", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't start uv, which installs audible-cli: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&out.stderr);
    // Its error can run over several lines, with the cause at the end.
    let why: Vec<&str> = said.lines().map(str::trim).skip_while(|l| !l.starts_with("error:")).collect();
    let why = if why.is_empty() { said.trim().to_string() } else { why.join(" ") };
    Err(format!("Couldn't install audible-cli: {}", why.chars().take(600).collect::<String>()))
}

/// Installs audible-cli into `dir`, which holds nothing else, and returns the program.
/// `latest` is the address of PyPI's description of uv, normally [`LATEST`].
pub fn install(latest: &str, dir: &Path, report: &dyn Fn(Progress)) -> Res<PathBuf> {
    let (os, arch) = (std::env::consts::OS, std::env::consts::ARCH);
    let name = wheel_name(os, arch).ok_or("audible-cli can't be installed on this kind of computer")?;
    let agent = agent();
    let release: serde_json::Value = agent
        .get(latest)
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(TOO_BIG).read_json())
        .map_err(|e| format!("Couldn't ask PyPI for uv, which installs audible-cli: {e}"))?;
    let asset = find_asset(&release, name)?;

    let parent = dir.parent().ok_or("There's nowhere to put audible-cli")?;
    fs::create_dir_all(parent).map_err(|e| format!("Couldn't create {}: {e}", parent.display()))?;
    // Both are cleared away by themselves, whatever happens.
    let mut zip = tempfile::tempfile_in(parent).map_err(|e| e.to_string())?;
    let work = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;

    if download(&agent, &asset, &mut zip, report)? != asset.sha256 {
        return Err("The uv download doesn't match PyPI's checksum, so it wasn't used. Try again.".into());
    }
    zip.rewind().map_err(|e| e.to_string())?;
    let unpacked = work.path().join("uv");
    unpack(zip, &unpacked)?;
    let uv = fs::read_dir(&unpacked)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path().join("scripts").join(format!("uv{}", std::env::consts::EXE_SUFFIX)))
        .find(|p| p.is_file())
        .ok_or("The uv download has no program in it")?;

    // It can't be moved into place afterwards, because the parts hold each other's full paths.
    clear(dir)?;
    let made = run_uv(&uv, dir, &work.path().join("cache")).and_then(|()| {
        audible::find_in(&[dir.join("bin")])
            .ok_or_else(|| "audible-cli was installed but doesn't run. A virus scanner may have blocked it.".into())
    });
    if made.is_err() {
        let _ = clear(dir);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_a_download_it_can_check() {
        let file = |name: &str, sum: &str| {
            serde_json::json!({"filename": name, "size": 5, "digests": {"sha256": sum}, "url": format!("https://x/{name}")})
        };
        let sum = "AB".repeat(32);
        let release = serde_json::json!({"urls": [
            file("uv-1-py3-none-musllinux_1_1_x86_64.whl", &sum),
            file("uv-1-py3-none-manylinux_2_17_x86_64.whl", &sum),
            file("uv-1-py3-none-macosx_10_12_x86_64.whl", &sum),
            file("uv-1-py3-none-win32.whl", &sum),
            file("uv-1-py3-none-win_amd64.whl", &sum),
            file("uv-1-py3-none-win_arm64.whl", ""),
        ]});
        let pick = |os, arch| find_asset(&release, wheel_name(os, arch).unwrap());
        let found = pick("windows", "x86_64").unwrap();
        assert_eq!((found.url.as_str(), found.sha256, found.size), ("https://x/uv-1-py3-none-win_amd64.whl", "ab".repeat(32), 5));
        assert!(pick("linux", "x86_64").unwrap().url.contains("manylinux"));
        assert!(pick("macos", "x86_64").unwrap().url.contains("macosx"));
        assert!(pick("windows", "aarch64").is_err(), "no checksum");
        assert!(pick("macos", "aarch64").is_err(), "not there");
        assert!(find_asset(&serde_json::json!({"message": "busy"}), ("a", "b")).is_err());
    }

    #[test]
    fn unpacks_names_with_backslashes_and_refuses_ones_that_lead_out() {
        let made = |names: &[&str]| {
            let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
            for name in names {
                zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
                zip.write_all(b"x").unwrap();
            }
            zip.finish().unwrap()
        };
        let dir = tempfile::tempdir().unwrap();
        unpack(made(&["audible\\audible.exe", "audible\\_internal\\base.zip", "audible/b.txt"]), dir.path()).unwrap();
        for file in ["audible/audible.exe", "audible/_internal/base.zip", "audible/b.txt"] {
            assert!(dir.path().join(file).is_file(), "{file}");
        }
        for bad in ["../out.txt", "a\\..\\..\\out.txt", "C:\\out.txt"] {
            assert!(unpack(made(&[bad]), &dir.path().join("in")).is_err(), "{bad}");
        }
    }
}
