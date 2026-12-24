//! The rules and the pacing, with made-up times and no network. All names are made up.

use banana_lastfm::api::{Error, Service};
use banana_lastfm::app::{Answer, App, Call, Out, QUIET, SEND_AT};
use banana_lastfm::store::Store;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const NOW: u64 = 1_800_000_000;

struct Run {
    app: App,
    start: Instant,
    at: Duration,
    dir: PathBuf,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Run {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("banana-lastfm-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = Store::open(&dir);
        store
            .sign_in("listener".into(), "sessionkey".into())
            .unwrap();
        let start = Instant::now();
        let service = Service::stand_in("http://127.0.0.1:1");
        Self {
            app: App::new(service, store, start),
            start,
            at: Duration::from_secs(60),
            dir,
        }
    }

    fn now(&self) -> Instant {
        self.start + self.at
    }

    fn pass(&mut self, seconds: u64) -> Out {
        self.at += Duration::from_secs(seconds);
        self.app.tick(self.now(), NOW)
    }

    fn says(&mut self, message: Value) -> Out {
        self.app.message(&message, self.now(), NOW)
    }

    fn start(&mut self, id: u64, seconds: u32) -> Out {
        self.says(json!({"type": "listenStart", "id": id, "artist": "Made Up", "title": format!("Song {id}"),
            "durationMs": seconds * 1000, "positionMs": 0, "startedAt": NOW, "nowPlaying": false}))
    }

    fn event(&mut self, kind: &str, id: u64, position: u32) -> Out {
        self.says(json!({"type": kind, "id": id, "positionMs": position * 1000}))
    }

    /// Plays a whole song.
    fn song(&mut self, id: u64, seconds: u32) -> Vec<Call> {
        let mut calls = self.start(id, seconds).calls;
        self.at += Duration::from_secs(u64::from(seconds));
        calls.extend(self.event("listenEnd", id, seconds).calls);
        calls
    }

    fn waiting(&self) -> usize {
        self.app.store.waiting.len()
    }
}

#[test]
fn a_song_counts_after_half_of_it_or_four_minutes_and_never_twice() {
    let mut run = Run::new("half");
    run.start(1, 200);
    run.pass(99);
    assert_eq!(run.waiting(), 0);
    run.pass(1);
    assert_eq!(run.waiting(), 1);
    run.pass(100);
    run.event("listenEnd", 1, 200);
    assert_eq!(run.waiting(), 1);

    run.start(2, 1_000);
    run.pass(239);
    assert_eq!(run.waiting(), 1);
    run.pass(1);
    assert_eq!(run.waiting(), 2);

    // Thirty seconds or less never counts.
    run.song(3, 30);
    assert_eq!(run.waiting(), 2);
}

#[test]
fn pauses_and_seeks_count_neither_way() {
    let mut run = Run::new("seek");
    run.start(1, 200);
    run.at += Duration::from_secs(40);
    run.event("listenPause", 1, 40);
    run.pass(3_600);
    assert_eq!(run.waiting(), 0, "a pause is not listening");
    run.event("listenResume", 1, 40);
    // Jumping ahead is not listening.
    run.says(json!({"type": "listenSeek", "id": 1, "fromMs": 40_000, "positionMs": 190_000}));
    run.at += Duration::from_secs(10);
    run.event("listenEnd", 1, 200);
    assert_eq!(run.waiting(), 0);
    // A message about a play that is over changes nothing.
    run.event("listenResume", 1, 0);
    run.pass(500);
    assert_eq!(run.waiting(), 0);
}

#[test]
fn ten_plays_go_at_once_and_fewer_wait_for_quiet() {
    let mut run = Run::new("batch");
    let mut calls = Vec::new();
    for id in 1..SEND_AT as u64 {
        calls.extend(run.song(id, 200));
    }
    assert!(calls.is_empty(), "no request per song");
    calls.extend(run.song(10, 200));
    let [Call::Scrobble(_, plays)] = calls.as_slice() else {
        panic!("one batch");
    };
    assert_eq!(plays.len(), SEND_AT);

    let mut run = Run::new("quiet");
    assert!(run.song(1, 200).is_empty());
    assert!(run.pass(QUIET.as_secs() - 1).calls.is_empty());
    assert_eq!(run.pass(1).calls.len(), 1);
}

#[test]
fn a_rate_limit_waits_long_and_a_refused_key_keeps_the_plays() {
    let mut run = Run::new("limit");
    run.song(1, 200);
    let mut calls = run.pass(QUIET.as_secs()).calls;
    let Some(Call::Scrobble(_, sent)) = calls.pop() else {
        panic!("a batch");
    };
    run.app.answer(
        Answer::Scrobbled(sent, Err(Error::RateLimited)),
        run.now(),
        NOW,
    );
    // At least half of a quarter of an hour, however it is spread.
    assert!(run.pass(7 * 60).calls.is_empty());
    let mut calls = run.pass(20 * 60).calls;
    let Some(Call::Scrobble(_, sent)) = calls.pop() else {
        panic!("tried again");
    };
    let out = run
        .app
        .answer(Answer::Scrobbled(sent, Err(Error::Session)), run.now(), NOW);
    assert_eq!(out.frames, [json!({"type": "signedOut"})]);
    assert_eq!(run.waiting(), 1);
    assert!(run.pass(24 * 60 * 60).calls.is_empty());
    // After a restart the row is told to connect again.
    let mut again = App::new(None, Store::open(&run.dir), run.now());
    let out = again.message(
        &json!({"type": "account", "id": 4, "action": "status"}),
        run.now(),
        NOW,
    );
    assert_eq!(out.frames[1], json!({"type": "signedOut"}));
}

#[test]
fn sign_in_gives_the_page_to_open_and_disconnect_removes_everything() {
    let mut run = Run::new("signin");
    run.says(json!({"type": "account", "id": 1, "action": "signOut"}));
    let out = run.says(json!({"type": "account", "id": 2, "action": "signIn"}));
    assert!(matches!(out.calls.as_slice(), [Call::Token]));
    assert!(out.frames.is_empty());
    let out = run.app.answer(
        Answer::Token(Ok("Ab3-dE6_gH9-jK2_mN5-pQ8_sT1-vW4_".into())),
        run.now(),
        NOW,
    );
    assert_eq!(
        out.frames[0]["authUrl"],
        "https://www.last.fm/api/auth?api_key=testkey&token=Ab3-dE6_gH9-jK2_mN5-pQ8_sT1-vW4_"
    );
    // Asked often by Banana, seldom of Last.fm.
    let status = json!({"type": "account", "id": 3, "action": "status"});
    assert!(run.says(status.clone()).calls.is_empty());
    run.at += Duration::from_secs(6);
    assert!(matches!(
        run.says(status.clone()).calls.as_slice(),
        [Call::Session(_)]
    ));
    let session = Ok(("listener".to_owned(), "key2".to_owned()));
    run.app.answer(
        Answer::Session("Ab3-dE6_gH9-jK2_mN5-pQ8_sT1-vW4_".into(), session),
        run.now(),
        NOW,
    );
    assert_eq!(run.says(status.clone()).frames[0]["signedIn"], true);

    run.song(5, 200);
    assert_eq!(run.waiting(), 1);
    let out = run.says(json!({"type": "account", "id": 6, "action": "signOut"}));
    assert_eq!(
        out.frames[0],
        json!({"type": "account", "id": 6, "signedIn": false})
    );
    assert!(
        std::fs::read_dir(&run.dir).unwrap().next().is_none(),
        "nothing left on disk"
    );
}

#[test]
fn a_counted_play_is_on_disk_at_once() {
    let mut run = Run::new("crash");
    run.start(1, 200);
    run.pass(100);
    assert_eq!(Store::open(&run.dir).waiting.len(), 1);
}
