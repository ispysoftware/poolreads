//! Really installs audible-cli in a temporary folder, on any system. It goes online and downloads about 60 MB,
//! so it only runs when asked for: `cargo test --test install_online -- --ignored`

use app_lib::install::{install, LATEST};

#[test]
#[ignore = "downloads about 60 MB"]
fn really_installs() {
    let keep = tempfile::tempdir().unwrap();
    let dir = keep.path().join("audible-cli");
    let exe = install(LATEST, &dir, &|_| {}).unwrap();
    assert!(exe.starts_with(&dir));
    let left: Vec<_> = keep.path().read_dir().unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["audible-cli"], "nothing left over");
}
