//! The built program against a stand-in Last.fm on this PC: sign in, play, leave, come back.
#![cfg(debug_assertions)]

use banana_lastfm::frames;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Answers each call and passes on its form. While `down` is set it answers that it is offline.
fn stand_in(down: Arc<AtomicBool>) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let (seen, calls) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let mut length = 0;
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                if line == "\r\n" || line.is_empty() {
                    break;
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let form = String::from_utf8(body).unwrap();
            let answer = if down.load(Ordering::SeqCst) {
                r#"{"error":11}"#
            } else if form.contains("method=auth.getToken") {
                r#"{"token":"Ab3-dE6_gH9-jK2_mN5-pQ8_sT1-vW4_"}"#
            } else if form.contains("method=auth.getSession") {
                r#"{"session":{"name":"listener","key":"sessionkey"}}"#
            } else if form.contains("method=track.scrobble") {
                r#"{"scrobbles":{}}"#
            } else {
                r#"{"nowplaying":{}}"#
            };
            let _ = seen.send(form);
            let _ = write!(
                stream.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (url, calls)
}

struct AddOn {
    child: Child,
}

impl AddOn {
    fn start(url: &str, data: &std::path::Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_banana-lastfm"))
            .env("BANANA_ADDON_DATA", data)
            .env("BANANA_LASTFM_TEST_URL", url)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut add_on = Self { child };
        add_on.say(json!({"type": "hello", "protocol": 1, "banana": "0.1.0"}));
        assert_eq!(add_on.hear()["type"], "hello");
        add_on
    }

    fn say(&mut self, message: Value) {
        frames::write(self.child.stdin.as_mut().unwrap(), &message).unwrap();
    }

    fn hear(&mut self) -> Value {
        frames::read(self.child.stdout.as_mut().unwrap())
            .unwrap()
            .unwrap()
    }

    fn shutdown(mut self) {
        self.say(json!({"type": "shutdown"}));
        assert!(self.child.wait().unwrap().success());
    }
}

#[test]
fn a_play_reaches_last_fm_after_a_sign_in_and_waits_while_it_is_offline() {
    let data = std::env::temp_dir().join(format!("banana-lastfm-process-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let down = Arc::new(AtomicBool::new(false));
    let (url, calls) = stand_in(Arc::clone(&down));
    let call = || calls.recv_timeout(Duration::from_secs(20)).unwrap();

    let mut add_on = AddOn::start(&url, &data);
    add_on.say(json!({"type": "account", "id": 1, "action": "signIn"}));
    assert!(
        add_on.hear()["authUrl"]
            .as_str()
            .unwrap()
            .ends_with("token=Ab3-dE6_gH9-jK2_mN5-pQ8_sT1-vW4_")
    );
    assert!(call().contains("method=auth.getToken"));
    thread::sleep(Duration::from_millis(6_100));
    add_on.say(json!({"type": "account", "id": 2, "action": "status"}));
    add_on.hear();
    assert!(call().contains("method=auth.getSession"));
    thread::sleep(Duration::from_millis(500));
    add_on.say(json!({"type": "account", "id": 3, "action": "status"}));
    assert_eq!(add_on.hear()["display"], "listener");

    // Offline: the play is heard long enough (a made-up 31 second song) and kept. It isn't shown as playing now
    // before 30 seconds; tests/app.rs checks that part.
    down.store(true, Ordering::SeqCst);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    add_on.say(
        json!({"type": "listenStart", "id": 1, "artist": "Made Up", "title": "First Song",
        "durationMs": 31_000, "positionMs": 0, "startedAt": now, "nowPlaying": true}),
    );
    thread::sleep(Duration::from_millis(16_000));
    add_on.say(json!({"type": "listenEnd", "id": 1, "positionMs": 16_000}));
    add_on.shutdown();
    assert!(call().contains("method=track.scrobble"), "tried at quit");
    assert!(data.join("waiting.json").exists());

    // Back again: what was left goes out by itself.
    down.store(false, Ordering::SeqCst);
    let mut add_on = AddOn::start(&url, &data);
    let sent = call();
    assert!(
        sent.contains("method=track.scrobble") && sent.contains("First+Song")
            || sent.contains("First%20Song"),
        "{sent}"
    );
    thread::sleep(Duration::from_millis(500));
    assert!(!data.join("waiting.json").exists());
    add_on.say(json!({"type": "account", "id": 4, "action": "signOut"}));
    add_on.hear();
    add_on.shutdown();
    assert!(!data.join("session.json").exists());
    let _ = std::fs::remove_dir_all(&data);
}

/// A library from anywhere but macOS, such as Homebrew, is missing on most Macs, and a program that needs it does not
/// start there.
#[cfg(target_os = "macos")]
#[test]
fn the_program_needs_only_the_libraries_of_macos() {
    let listed = Command::new("/usr/bin/otool")
        .arg("-L")
        .arg(env!("CARGO_BIN_EXE_banana-lastfm"))
        .output()
        .expect("otool, from Apple's command line tools");
    let listed = String::from_utf8(listed.stdout).unwrap();
    // The first line names the program itself.
    let libraries: Vec<&str> = listed.lines().skip(1).map(str::trim).collect();
    assert!(
        libraries
            .iter()
            .any(|library| library.starts_with("/usr/lib/libSystem.")),
        "the names can be found"
    );
    for library in libraries {
        assert!(
            library.starts_with("/usr/lib/") || library.starts_with("/System/Library/"),
            "{library}"
        );
    }
}
