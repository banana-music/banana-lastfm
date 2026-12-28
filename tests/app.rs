//! The rules and the pacing, with made-up times and no network. All names are made up.

use banana_lastfm::api::{Error, Service};
use banana_lastfm::app::{Answer, App, Call, Out, QUIET, SEND_AT};
use banana_lastfm::play::{MAX_TEXT_CHARS, Song};
use banana_lastfm::store::{MAX_FILE_BYTES, MAX_WAITING, Store, Waiting};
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

    /// The clock on the wall moves with the made-up one.
    fn secs(&self) -> u64 {
        NOW + self.at.as_secs()
    }

    fn pass(&mut self, seconds: u64) -> Out {
        self.at += Duration::from_secs(seconds);
        self.app.tick(self.now(), self.secs())
    }

    fn says(&mut self, message: Value) -> Out {
        self.app.message(&message, self.now(), self.secs())
    }

    fn answer(&mut self, answer: Answer) -> Out {
        self.app.answer(answer, self.now(), self.secs())
    }

    fn start(&mut self, id: u64, seconds: u32) -> Out {
        self.says(json!({"type": "listenStart", "id": id, "artist": "Made Up", "title": format!("Song {id}"),
            "durationMs": seconds * 1000, "positionMs": 0, "startedAt": self.secs(), "nowPlaying": false}))
    }

    /// A song starts, Banana asks for it to be shown as playing now, and it plays for 30 seconds. True when that is
    /// sent. Never at once.
    fn shown(&mut self, id: u64) -> bool {
        let out = self.ask_shown(id);
        assert!(!now_playing(&out), "not before 30 seconds");
        now_playing(&self.pass(30))
    }

    fn ask_shown(&mut self, id: u64) -> Out {
        self.says(json!({"type": "listenStart", "id": id, "artist": "Made Up",
            "title": format!("Song {id}"), "durationMs": 200_000, "positionMs": 0, "startedAt": self.secs(),
            "nowPlaying": true}))
    }

    /// Like a restart of Banana: a new add-on with what is on disk.
    fn restart(&mut self) {
        let service = Service::stand_in("http://127.0.0.1:1");
        self.app = App::new(service, Store::open(&self.dir), self.now());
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

fn now_playing(out: &Out) -> bool {
    out.calls
        .iter()
        .any(|call| matches!(call, Call::NowPlaying(..)))
}

#[test]
fn now_playing_goes_after_30_seconds_heard_and_once() {
    let mut run = Run::new("np-30");
    assert!(!now_playing(&run.ask_shown(1)));
    assert!(!now_playing(&run.pass(29)));
    // The add-on wakes up for it by itself.
    let at = run.app.next_tick(run.now()).unwrap();
    assert!(at <= run.now() + Duration::from_secs(1));
    assert!(now_playing(&run.pass(1)));
    assert!(!now_playing(&run.pass(60)));
    assert!(!now_playing(&run.event("listenPause", 1, 90)));
    assert!(!now_playing(&run.event("listenResume", 1, 90)));
}

#[test]
fn a_pause_stops_the_30_seconds_and_a_jump_ahead_is_not_heard() {
    let mut run = Run::new("np-pause");
    run.ask_shown(1);
    run.pass(20);
    run.event("listenPause", 1, 20);
    // Paused for a minute: still not shown, and nothing to wake up for.
    assert!(!now_playing(&run.pass(60)));
    run.event("listenResume", 1, 20);
    assert!(!now_playing(&run.pass(9)));
    assert!(now_playing(&run.pass(1)));

    run.ask_shown(2);
    run.pass(5);
    // A jump from 5 to 150 seconds: only 5 seconds were heard.
    run.says(json!({"type": "listenSeek", "id": 2, "fromMs": 5_000, "positionMs": 150_000}));
    assert!(!now_playing(&run.pass(24)));
    assert!(now_playing(&run.pass(1)));
}

#[test]
fn a_song_skipped_before_30_seconds_is_never_shown() {
    let mut run = Run::new("np-skip");
    run.ask_shown(1);
    run.pass(29);
    assert!(!now_playing(&run.event("listenEnd", 1, 29)));
    assert!(!now_playing(&run.pass(600)));
    // The next song starts its own 30 seconds.
    run.ask_shown(2);
    assert!(!now_playing(&run.pass(29)));
    assert!(now_playing(&run.pass(1)));
}

#[test]
fn a_song_ended_at_30_seconds_is_still_shown() {
    let mut run = Run::new("np-end");
    run.ask_shown(1);
    run.at += Duration::from_secs(30);
    assert!(now_playing(&run.event("listenEnd", 1, 30)));
}

#[test]
fn a_stall_reported_as_a_pause_is_not_heard() {
    let mut run = Run::new("np-stall");
    run.ask_shown(1);
    // 31 seconds on the clock, but the song only moved 15 before Banana said it stopped: checked by the clock
    // before the pause, it would be shown here.
    run.at += Duration::from_secs(31);
    assert!(!now_playing(&run.event("listenPause", 1, 15)));
    run.event("listenResume", 1, 15);
    assert!(!now_playing(&run.pass(14)));
    assert!(now_playing(&run.pass(1)));
}

#[test]
fn not_shown_when_banana_did_not_ask() {
    let mut run = Run::new("np-off");
    run.start(1, 200);
    assert!(!now_playing(&run.pass(30)));
    assert!(!now_playing(&run.pass(200)));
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

/// The names of the files in the add-on's folder.
fn kept(run: &Run) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(&run.dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect()
}

#[test]
fn a_crash_in_the_first_sign_in_leaves_nothing_after_the_next_start() {
    let mut run = Run::new("crash-signin");
    // The file was written and never put in its place.
    std::fs::rename(run.dir.join("session.json"), run.dir.join("session.tmp")).unwrap();
    run.restart();
    let out = run.says(json!({"type": "account", "id": 1, "action": "status"}));
    assert_eq!(out.frames[0]["signedIn"], false);
    assert!(kept(&run).is_empty(), "{:?}", kept(&run));
}

#[test]
fn disconnect_also_removes_files_that_never_got_their_name() {
    let mut run = Run::new("unfinished");
    run.song(1, 200);
    for name in ["session.tmp", "waiting.tmp"] {
        std::fs::write(run.dir.join(name), "{}").unwrap();
    }
    run.says(json!({"type": "account", "id": 1, "action": "signOut"}));
    assert!(kept(&run).is_empty(), "{:?}", kept(&run));
}

/// Plays one song, waits until it goes and answers for it.
fn send_one(run: &mut Run, id: u64, answer: Result<(), Error>) {
    run.song(id, 200);
    let calls = (0..200)
        .map(|_| run.pass(60).calls)
        .find(|calls| !calls.is_empty())
        .expect("the play is sent");
    let [Call::Scrobble(_, sent)] = calls.as_slice() else {
        panic!("one batch");
    };
    run.answer(Answer::Scrobbled(sent.clone(), answer));
}

#[test]
fn too_many_requests_stops_now_playing_for_a_day_also_after_a_restart() {
    let mut run = Run::new("paused");
    assert!(run.shown(1));
    run.answer(Answer::NowPlaying(Err(Error::RateLimited)));
    // The plays still go, once Last.fm's wait is over.
    send_one(&mut run, 2, Ok(()));
    assert_eq!(run.waiting(), 0);
    assert!(!run.shown(3));
    run.restart();
    assert!(!run.shown(4));
    // Nor does connecting again, as the limit is the key's.
    run.says(json!({"type": "account", "id": 90, "action": "signOut"}));
    run.app
        .store
        .sign_in("listener".into(), "sessionkey".into())
        .unwrap();
    run.restart();
    assert!(!run.shown(40));
    run.pass(20 * 60 * 60);
    assert!(!run.shown(5));
    run.pass(4 * 60 * 60);
    assert!(run.shown(6));
}

#[test]
fn too_many_requests_for_plays_stops_now_playing_too() {
    let mut run = Run::new("paused-plays");
    send_one(&mut run, 1, Err(Error::RateLimited));
    assert_eq!(run.waiting(), 1);
    // Tried again after the wait, and taken.
    let calls = (0..600)
        .map(|_| run.pass(60).calls)
        .find(|calls| !calls.is_empty())
        .expect("tried again");
    let [Call::Scrobble(_, sent)] = calls.as_slice() else {
        panic!("one batch");
    };
    run.answer(Answer::Scrobbled(sent.clone(), Ok(())));
    assert_eq!(run.waiting(), 0);
    assert!(!run.shown(2));
    run.pass(24 * 60 * 60);
    assert!(run.shown(3));
}

#[test]
fn two_weeks_of_plays_fit_on_disk_and_long_names_are_cut() {
    let mut run = Run::new("full");
    let long = "x".repeat(1_000);
    run.says(
        json!({"type": "listenStart", "id": 1, "artist": long, "title": long, "album": long,
        "durationMs": 200_000, "positionMs": 0, "startedAt": NOW, "nowPlaying": false}),
    );
    run.pass(100);
    let kept = &run.app.store.waiting[0].song;
    assert_eq!(kept.artist.chars().count(), MAX_TEXT_CHARS);
    assert_eq!(kept.title.chars().count(), MAX_TEXT_CHARS);
    assert_eq!(kept.album.as_ref().unwrap().chars().count(), MAX_TEXT_CHARS);

    // The largest list there can be: every character takes six bytes on disk.
    let widest = "\u{1}".repeat(MAX_TEXT_CHARS);
    let plays: Vec<Waiting> = (0..MAX_WAITING as u64)
        .map(|at| Waiting {
            song: Song {
                artist: widest.clone(),
                title: widest.clone(),
                album: Some(widest.clone()),
                duration_ms: Some(u32::MAX),
            },
            at: u64::MAX - at,
        })
        .collect();
    let bytes = serde_json::to_vec(&plays).unwrap();
    assert!(
        bytes.len() as u64 <= MAX_FILE_BYTES,
        "{} bytes",
        bytes.len()
    );
    std::fs::write(run.dir.join("waiting.json"), bytes).unwrap();
    assert_eq!(Store::open(&run.dir).waiting, plays);

    // A longer list from before keeps the newest plays.
    let many: Vec<Waiting> = (0..MAX_WAITING as u64 + 5)
        .map(|at| Waiting {
            song: Song {
                artist: "Made Up".into(),
                title: format!("Song {at}"),
                album: None,
                duration_ms: None,
            },
            at: NOW + at,
        })
        .collect();
    std::fs::write(
        run.dir.join("waiting.json"),
        serde_json::to_vec(&many).unwrap(),
    )
    .unwrap();
    assert_eq!(Store::open(&run.dir).waiting, many[5..]);
}

#[test]
fn a_counted_play_is_on_disk_at_once() {
    let mut run = Run::new("crash");
    run.start(1, 200);
    run.pass(100);
    assert_eq!(Store::open(&run.dir).waiting.len(), 1);
}

/// The session key is the listener's sign-in to Last.fm, so its file is closed to others whatever the folder allows.
#[cfg(unix)]
#[test]
fn only_the_listener_can_read_what_is_kept() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut run = Run::new("private");
    let private = |run: &Run, name: &str| {
        let about = std::fs::metadata(run.dir.join(name)).unwrap();
        assert_eq!(about.permissions().mode() & 0o777, 0o600, "{name}");
    };
    private(&run, "session.json");
    run.song(1, 200);
    private(&run, "waiting.json");
    run.app.store.pause_now_playing(NOW);
    private(&run, "now-playing-paused.json");

    // Also when a crash left a file that others can read, and when Last.fm took the key back.
    let left = run.dir.join("session.tmp");
    std::fs::write(&left, "").unwrap();
    std::fs::set_permissions(&left, std::fs::Permissions::from_mode(0o644)).unwrap();
    run.app.store.refused();
    private(&run, "session.json");
    assert!(!left.exists());
}
