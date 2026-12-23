//! Runs the Audible side against a stand-in for audible-cli, so nothing here goes online.
//! The stand-in is a shell script, so these only run on macOS and Linux.
#![cfg(unix)]

use app_lib::audible::*;
use app_lib::engine::{probe, CANCELLED};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// Behaves like audible-cli for the handful of commands the app uses.
const STAND_IN: &str = r#"#!/bin/sh
here=$(dirname "$0")
value_after() { want=$1; shift; while [ $# -gt 1 ]; do [ "$1" = "$want" ] && { echo "$2"; return; }; shift; done; }
case "$1 $2 $3" in
  "--help "*) echo "Commands: activation-bytes  api  download  library" ;;
  "manage auth-file add")
    echo "" >&2
    echo "Login with amazon to your audible account now." >&2
    echo "https://www.amazon.com.au/ap/signin?stand-in=1" >&2
    printf "Please insert the copied url (after login): " >&2
    read address || { echo "Aborted!" >&2; exit 1; }
    case "$address" in
      *authorization_code=good*) echo '{}' > "$AUDIBLE_CONFIG_DIR/laploader.json" ;;
      *) echo "error: Amazon said no" >&2; exit 1 ;;
    esac ;;
  "manage auth-file remove") rm "$AUDIBLE_CONFIG_DIR/laploader.json" ;;
  "library export "*) cp "$here/library.json" "$(value_after --output "$@")" ;;
  "download --asin "*)
    [ -f "$here/slow" ] && exec sleep 30
    [ -f "$AUDIBLE_CONFIG_DIR/laploader.json" ] || { echo "error: Client error '401 Unauthorized'" >&2; exit 1; }
    out=$(value_after --output-dir "$@")
    cp "$here/book.m4b" "$out/$3-AAX_44_128.aaxc"
    cp "$here/book.voucher" "$out/$3-AAX_44_128.voucher" ;;
  *) echo "error: the stand-in doesn't know: $*" >&2; exit 2 ;;
esac
"#;

struct Setup {
    _keep: tempfile::TempDir,
    cli: Cli,
    root: PathBuf,
}

fn setup() -> Setup {
    let keep = tempfile::tempdir().unwrap();
    let root = keep.path().to_path_buf();
    let exe = root.join("bin/audible");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(&exe, STAND_IN).unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        root.join("bin/library.json"),
        r#"[{"asin": "B00TESTING", "title": "Test: Book?", "authors": "A. Writer", "runtime_length_min": 1,
             "purchase_date": "2026-01-01T00:00:00Z", "cover_url": "-"}]"#,
    )
    .unwrap();
    fs::write(
        root.join("bin/book.voucher"),
        r#"{"content_license": {"license_response": {"key": "00112233445566778899aabbccddeeff",
            "iv": "ffeeddccbbaa99887766554433221100"},
            "content_metadata": {"content_reference": {"content_size_in_bytes": 1000}}}}"#,
    )
    .unwrap();
    assert_eq!(find_cli(Some(&root), &root.join("none")), Some(exe.clone()), "looks in the chosen folder's bin");
    Setup { _keep: keep, cli: Cli { exe, dir: root.join("config") }, root }
}

/// A minute of tone with two chapters, locked the way Audible does it with the key above.
const LOCKED_BOOK: &[u8] = include_bytes!("data/locked.aaxc");

fn sign_in(s: &Setup) {
    let login = begin_login(&s.cli, "au").unwrap();
    finish_login(login, &s.cli, "https://www.amazon.com.au/ap/maplanding?openid.oa2.authorization_code=good").unwrap();
}

#[test]
fn signs_in_and_out() {
    let s = setup();
    assert_eq!(signed_in(&s.cli.dir), None);
    assert!(begin_login(&s.cli, "xx").is_err(), "unknown marketplace");

    let login = begin_login(&s.cli, "au").unwrap();
    assert_eq!(login.url, "https://www.amazon.com.au/ap/signin?stand-in=1");
    let refused = finish_login(login, &s.cli, "https://www.amazon.com.au/ap/maplanding?openid.oa2.authorization_code=bad");
    assert_eq!(refused.unwrap_err(), "Signing in didn't work. Amazon said no");
    assert_eq!(signed_in(&s.cli.dir), None);

    cancel_login(begin_login(&s.cli, "au").unwrap());
    assert_eq!(signed_in(&s.cli.dir), None);

    sign_in(&s);
    assert_eq!(signed_in(&s.cli.dir).as_deref(), Some("au"));
    assert_eq!(begin_login(&s.cli, "au").err().as_deref(), Some("Already signed in"));

    assert_eq!(sign_out(&s.cli, &s.root.join("library.json")).unwrap(), None);
    assert_eq!(signed_in(&s.cli.dir), None);
}

#[test]
fn lists_fetches_and_unlocks_a_book() {
    let s = setup();
    fs::write(s.root.join("bin/book.m4b"), LOCKED_BOOK).unwrap();
    sign_in(&s);
    let (books_dir, work, cache) = (s.root.join("My Books"), s.root.join("work"), s.root.join("library.json"));

    let listed = library(&s.cli, &cache, false, &books_dir).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].files.is_empty());

    let stages = Mutex::new(Vec::new());
    let saved = fetch(&s.cli, &listed[0], &books_dir, &work, &|| false, &|p| {
        let mut seen = stages.lock().unwrap();
        if seen.last() != Some(&p.stage) {
            seen.push(p.stage);
        }
    })
    .unwrap();

    assert_eq!(saved, [books_dir.join("Test Book [B00TESTING].m4b")]);
    let made = probe(&saved[0]);
    assert_eq!(made.problem, None);
    assert!((made.duration - 60.0).abs() < 1.0, "{}", made.duration);
    assert_eq!(made.chapters.iter().map(|c| c.title.as_str()).collect::<Vec<_>>(), ["One", "Två"]);
    assert!(stages.lock().unwrap().contains(&"unlock"));
    assert!(!work.join("B00TESTING").exists(), "the working copy is cleared away");

    // The saved copy is found again without going back to Audible.
    fs::remove_file(s.root.join("bin/library.json")).unwrap();
    assert_eq!(library(&s.cli, &cache, false, &books_dir).unwrap()[0].files, saved);
    assert!(library(&s.cli, &cache, true, &books_dir).is_err(), "a refresh does go back");
}

#[test]
fn a_failed_or_cancelled_fetch_says_why() {
    let s = setup();
    fs::write(s.root.join("bin/book.m4b"), LOCKED_BOOK).unwrap();
    let book = Book { asin: "B00TESTING".into(), title: "T".into(), minutes: 1, ..Default::default() };
    let go = |stop: &(dyn Fn() -> bool + Sync)| fetch(&s.cli, &book, &s.root.join("b"), &s.root.join("w"), stop, &|_| {});

    assert!(go(&|| false).unwrap_err().starts_with("Audible didn't accept the saved sign-in"));

    fs::write(s.root.join("bin/slow"), "").unwrap();
    let stop = AtomicBool::new(false);
    let started = std::time::Instant::now();
    let result = std::thread::scope(|t| {
        t.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(600));
            stop.store(true, Ordering::Relaxed);
        });
        go(&|| stop.load(Ordering::Relaxed))
    });
    assert_eq!(result.unwrap_err(), CANCELLED);
    assert!(started.elapsed().as_secs() < 10);
    assert!(!s.root.join("b").read_dir().unwrap().any(|_| true), "nothing half-made in the books folder");

    let bad = Book { asin: "../../x".into(), ..book.clone() };
    assert!(fetch(&s.cli, &bad, &s.root.join("b"), &s.root.join("w"), &|| false, &|_| {}).is_err());
}

#[test]
fn a_wrong_key_is_noticed() {
    let s = setup();
    fs::write(s.root.join("bin/book.m4b"), LOCKED_BOOK).unwrap();
    sign_in(&s);
    let voucher = s.root.join("bin/book.voucher");
    let book = Book { asin: "B00TESTING".into(), title: "T".into(), minutes: 1, ..Default::default() };
    for (key, says) in [("10112233445566778899aabbccddeeff", "doesn't play"), ("0011", "no key in it")] {
        let text = fs::read_to_string(&voucher).unwrap();
        let old = text.split("\"key\": \"").nth(1).unwrap().split('"').next().unwrap().to_string();
        fs::write(&voucher, text.replace(&old, key)).unwrap();
        let result = fetch(&s.cli, &book, &s.root.join("b"), &s.root.join("w"), &|| false, &|_| {});
        assert!(result.unwrap_err().contains(says));
        assert!(!s.root.join("b").read_dir().unwrap().any(|_| true), "nothing unplayable in the books folder");
    }
}

#[test]
fn keeps_using_the_books_folder_from_before_the_rename() {
    let music = tempfile::tempdir().unwrap();
    assert_eq!(default_books_dir(music.path(), "PoolReads"), music.path().join("PoolReads"));
    std::fs::create_dir(music.path().join("Lap Loader")).unwrap();
    assert_eq!(default_books_dir(music.path(), "PoolReads"), music.path().join("Lap Loader"));
}
