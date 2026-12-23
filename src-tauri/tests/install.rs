//! Installs a stand-in for audible-cli, using a stand-in for uv from a small web server on this computer, so nothing
//! here goes online. The stand-ins are shell scripts, so these only run on macOS and Linux.
#![cfg(unix)]

use app_lib::audible::find_cli;
use app_lib::install::install;
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Mutex;

/// Every download the app might pick, so the tests run on any Mac or Linux computer.
const NAMES: [&str; 4] = [
    "uv-1-py3-none-manylinux_2_17_x86_64.whl",
    "uv-1-py3-none-manylinux_2_17_aarch64.whl",
    "uv-1-py3-none-macosx_10_12_x86_64.whl",
    "uv-1-py3-none-macosx_11_0_arm64.whl",
];
/// Where the program is in uv's download.
const INSIDE: &str = "uv-1.data/scripts/uv";

fn zipped(name: &str, script: &str) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(name, zip::write::SimpleFileOptions::default().unix_permissions(0o755)).unwrap();
    zip.write_all(script.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// Serves a release holding `zip` and returns the address that describes it.
fn serve(zip: Vec<u8>, digest: String) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let root = format!("http://{}", server.local_addr().unwrap());
    let assets: Vec<_> = NAMES
        .iter()
        .map(|n| serde_json::json!({"filename": n, "size": zip.len(), "digests": {"sha256": digest}, "url": format!("{root}/zip")}))
        .collect();
    let release = serde_json::json!({ "urls": assets }).to_string().into_bytes();
    std::thread::spawn(move || {
        for stream in server.incoming() {
            let mut stream = stream.unwrap();
            let mut lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
            let asked = lines.next().unwrap_or_default();
            lines.take_while(|l| !l.is_empty()).for_each(drop);
            let body = if asked.contains("/zip") { &zip } else { &release };
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = stream.write_all(body);
        }
    });
    format!("{root}/latest")
}

fn digest(zip: &[u8]) -> String {
    Sha256::digest(zip).iter().map(|b| format!("{b:02x}")).collect()
}

fn names_in(dir: &Path) -> Vec<String> {
    dir.read_dir().unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
}

/// Behaves like `uv tool install`, given what the installed audible-cli should do.
fn uv_making(audible: &str) -> String {
    format!(
        "#!/bin/sh\ncase \"$*\" in *'audible-cli>='*'--with audible>=0.13.1') ;; *) exit 9 ;; esac\n\
         mkdir -p \"$UV_TOOL_BIN_DIR\" \"$UV_CACHE_DIR\"\n\
         printf '#!/bin/sh\\n{audible}\\n' > \"$UV_TOOL_BIN_DIR/audible\"\nchmod +x \"$UV_TOOL_BIN_DIR/audible\"\n"
    )
}
const WORKS: &str = "echo activation-bytes";

#[test]
fn installs_a_copy_the_app_then_finds() {
    let keep = tempfile::tempdir().unwrap();
    let dir = keep.path().join("new/audible-cli");
    // An earlier copy is replaced.
    std::fs::create_dir_all(dir.join("audible")).unwrap();
    std::fs::write(dir.join("audible/audible"), "").unwrap();

    let zip = zipped(INSIDE, &uv_making(WORKS));
    let (size, sum) = (zip.len() as f64, digest(&zip));
    let seen = Mutex::new(Vec::new());
    let exe = install(&serve(zip, sum), &dir, &|p| seen.lock().unwrap().push((p.done, p.total))).unwrap();

    assert_eq!(exe, dir.join("bin/audible"));
    assert_eq!(seen.lock().unwrap().last(), Some(&(size, size)));
    assert_eq!(names_in(&dir), ["bin"], "the old copy is gone");
    assert_eq!(names_in(dir.parent().unwrap()), ["audible-cli"], "nothing left over");
    // One already on this computer comes first, so only check that something is found.
    assert!(find_cli(None, &dir).is_some());
}

#[test]
fn refuses_a_download_that_fails_its_checks() {
    let keep = tempfile::tempdir().unwrap();
    let dir = keep.path().join("audible-cli");
    let good = zipped(INSIDE, &uv_making(WORKS));

    let wrong = install(&serve(good, digest(b"something else")), &dir, &|_| {});
    assert!(wrong.unwrap_err().contains("checksum"));
    assert_eq!(names_in(keep.path()), Vec::<String>::new());

    for (script, says) in [
        (uv_making("exit 1"), "doesn't run"),
        ("#!/bin/sh\necho 'Resolving' >&2\necho 'error: No room' >&2\nexit 1\n".into(), "audible-cli: error: No room"),
    ] {
        let dud = zipped(INSIDE, &script);
        let sum = digest(&dud);
        let said = install(&serve(dud, sum), &dir, &|_| {}).unwrap_err();
        assert!(said.contains(says), "{said}");
        assert!(!dir.exists(), "nothing half-installed");
    }

    let nobody = "http://127.0.0.1:1/latest";
    assert!(install(nobody, &dir, &|_| {}).unwrap_err().starts_with("Couldn't ask PyPI"));
}

/// The real thing, which goes online: `cargo test --test install -- --ignored`
#[test]
#[ignore = "downloads about 60 MB"]
fn really_installs() {
    let keep = tempfile::tempdir().unwrap();
    let dir = keep.path().join("audible-cli");
    let exe = install(app_lib::install::LATEST, &dir, &|_| {}).unwrap();
    assert!(exe.starts_with(&dir));
    assert_eq!(names_in(keep.path()), ["audible-cli"], "nothing left over");
}
