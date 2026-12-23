//! Checks for updates against a small web server on this computer, so nothing here goes online.

use app_lib::update::newer;
use semver::Version;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;

/// Answers one request and returns the address to ask.
fn serve(status: &'static str, body: &'static str) -> String {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/latest", server.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        let lines = BufReader::new(stream.try_clone().unwrap()).lines().map_while(Result::ok);
        lines.take_while(|l| !l.is_empty()).for_each(drop);
        let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    url
}

#[test]
fn finds_only_newer_versions() {
    let current = Version::new(0, 9, 0);
    for (release, expected) in [
        (r#"{"tag_name": "v0.10.0"}"#, Some(Version::new(0, 10, 0))),
        (r#"{"tag_name": "1.0.0"}"#, Some(Version::new(1, 0, 0))),
        (r#"{"tag_name": "v0.9.0"}"#, None),
        (r#"{"tag_name": "v0.8.9"}"#, None),
    ] {
        assert_eq!(newer(&serve("200 OK", release), &current).unwrap(), expected, "{release}");
    }
}

#[test]
fn fails_without_a_usable_answer() {
    let current = Version::new(0, 1, 0);
    // What GitHub says when nothing has been published.
    assert!(newer(&serve("404 Not Found", r#"{"message": "Not Found"}"#), &current).is_err());
    assert!(newer(&serve("200 OK", "<html>"), &current).is_err());
    assert!(newer(&serve("200 OK", "{}"), &current).is_err());
    assert!(newer(&serve("200 OK", r#"{"tag_name": "newest"}"#), &current).is_err());
    assert!(newer("http://127.0.0.1:1/latest", &current).is_err());
}
