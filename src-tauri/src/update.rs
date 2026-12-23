//! Looks for a newer PoolReads on GitHub. It only says that there is one: getting it is left to the person.
//! No Tauri in here, so it can be tested on its own.

use crate::engine::Res;
use crate::install;
use semver::Version;

/// GitHub's description of the newest published release. Drafts and pre-releases don't count.
pub const LATEST: &str = "https://api.github.com/repos/ispysoftware/poolreads/releases/latest";
/// The page to download it from.
pub const PAGE: &str = "https://github.com/ispysoftware/poolreads/releases/latest";

/// The newest release's version, if it's newer than `current`.
pub fn newer(latest: &str, current: &Version) -> Res<Option<Version>> {
    let failed = |e: &dyn std::fmt::Display| format!("Couldn't look for a newer version: {e}");
    let release: serde_json::Value = install::agent()
        .get(latest)
        .call()
        .and_then(|mut r| r.body_mut().read_json())
        .map_err(|e| failed(&e))?;
    let tag = release["tag_name"].as_str().ok_or_else(|| failed(&"GitHub gave no version"))?;
    let version = Version::parse(tag.trim_start_matches('v')).map_err(|e| failed(&e))?;
    Ok((version > *current).then_some(version))
}
