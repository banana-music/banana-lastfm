//! The add-on itself: Banana's messages and Last.fm's answers come in, frames and calls to make go out. Nothing here
//! waits on the network, so what Banana says is always read at once and timed right.

use crate::api::{Error, Service};
use crate::play::{MAX_TEXT_CHARS, Play, Song};
use crate::store::{MAX_BATCH, Store, Waiting};
use serde_json::{Value, json};
use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

/// This many waiting plays are sent without waiting for the music to stop.
pub const SEND_AT: usize = 10;
/// How long nothing has to play before what waits is sent.
pub const QUIET: Duration = Duration::from_secs(5 * 60);
/// The first and longest wait after a call that did not work, and after "too many requests". Each is then spread.
const RETRY: (Duration, Duration) = (Duration::from_secs(60), Duration::from_secs(60 * 60));
const LIMITED: (Duration, Duration) = (
    Duration::from_secs(15 * 60),
    Duration::from_secs(6 * 60 * 60),
);
/// Banana asks how a sign-in stands every few seconds. Last.fm is asked no more often than this.
const ASK_EVERY: Duration = Duration::from_secs(6);
/// As long as Banana waits for a sign-in.
const SIGN_IN_WAIT: Duration = Duration::from_secs(10 * 60);
/// What was left from the last run goes after a short wait that differs from copy to copy.
const START_WAIT: Duration = Duration::from_secs(10);

/// A call for the network thread.
pub enum Call {
    Token,
    Session(String),
    NowPlaying(String, Song),
    Scrobble(String, Vec<Waiting>),
}

pub enum Answer {
    Token(Result<String, Error>),
    Session(String, Result<(String, String), Error>),
    NowPlaying(Result<(), Error>),
    Scrobbled(Vec<Waiting>, Result<(), Error>),
}

pub fn perform(service: &Service, call: Call) -> Answer {
    match call {
        Call::Token => Answer::Token(service.token()),
        Call::Session(token) => {
            let result = service.session(&token);
            Answer::Session(token, result)
        }
        Call::NowPlaying(key, song) => Answer::NowPlaying(service.now_playing(&key, &song)),
        Call::Scrobble(key, plays) => {
            let result = service.scrobble(&key, &plays);
            Answer::Scrobbled(plays, result)
        }
    }
}

struct SignIn {
    token: String,
    since: Instant,
    asked: Option<Instant>,
}

/// What [`App`] wants done after a message.
#[derive(Default)]
pub struct Out {
    pub frames: Vec<Value>,
    pub calls: Vec<Call>,
}

pub struct App {
    service: Option<Service>,
    pub store: Store,
    sign_in: Option<SignIn>,
    /// The `account` request that waits for a token.
    asking: Option<u64>,
    play: Option<Play>,
    /// When music was last heard.
    heard_at: Instant,
    /// True while a batch is on its way.
    sending: bool,
    /// Nothing is sent before this.
    held_until: Instant,
    wait: Duration,
    /// What is left from before is owed to Last.fm, quiet or not.
    owed: bool,
}

/// Half to one and a half times `wait`, so that many copies do not ask at once.
fn spread(wait: Duration) -> Duration {
    let random = RandomState::new().hash_one(wait) % 1000;
    wait / 2 + wait * u32::try_from(random).unwrap_or(500) / 1000
}

impl App {
    pub fn new(service: Option<Service>, store: Store, now: Instant) -> Self {
        let owed = !store.waiting.is_empty();
        Self {
            service,
            store,
            sign_in: None,
            asking: None,
            play: None,
            heard_at: now,
            sending: false,
            held_until: now + spread(START_WAIT),
            wait: Duration::ZERO,
            owed,
        }
    }

    fn key(&self) -> Option<String> {
        self.service.as_ref()?;
        self.store.session.as_ref()?.key.clone()
    }

    fn account(&self, id: u64) -> Value {
        match (&self.store.session, self.key()) {
            (Some(session), Some(_)) => {
                let name: String = session.name.chars().take(60).collect();
                json!({"type": "account", "id": id, "signedIn": true, "display": name})
            }
            _ => match (&self.sign_in, &self.service) {
                (Some(sign_in), Some(service)) => {
                    json!({"type": "account", "id": id, "signedIn": false,
                    "authUrl": service.sign_in_url(&sign_in.token)})
                }
                _ => json!({"type": "account", "id": id, "signedIn": false}),
            },
        }
    }

    /// One message from Banana. `now_secs` is the time in seconds since 1970.
    pub fn message(&mut self, message: &Value, now: Instant, now_secs: u64) -> Out {
        let mut out = Out::default();
        let kind = message["type"].as_str().unwrap_or_default();
        let id = message["id"].as_u64().unwrap_or_default();
        let ms = |name: &str| message[name].as_u64().and_then(|ms| u32::try_from(ms).ok());
        let position = ms("positionMs").unwrap_or_default();
        match kind {
            "hello" => {
                out.frames.push(
                    json!({"type": "hello", "protocol": 1, "capabilities": ["account", "listen"],
                    "name": "Last.fm"}),
                );
            }
            "account" => self.account_request(id, message["action"].as_str(), now, &mut out),
            "listenStart" => {
                let text = |name: &str| {
                    message[name]
                        .as_str()
                        .filter(|text| !text.is_empty())
                        .map(|text| text.chars().take(MAX_TEXT_CHARS).collect::<String>())
                };
                if let (Some(artist), Some(title)) = (text("artist"), text("title")) {
                    let song = Song {
                        artist,
                        title,
                        album: text("album"),
                        duration_ms: ms("durationMs"),
                    };
                    let started_at = message["startedAt"].as_u64().unwrap_or(now_secs);
                    // Shown as playing now only once it has been heard for 30 seconds (see `announce`).
                    let announce = message["nowPlaying"] == true;
                    self.play = Some(Play::new(id, song, started_at, position, now, announce));
                    self.heard_at = now;
                }
            }
            "listenPause" | "listenResume" | "listenSeek" | "listenEnd" => {
                let ours = self.play.as_ref().is_some_and(|play| play.id == id);
                if let Some(play) = self.play.as_mut().filter(|_| ours) {
                    match kind {
                        "listenPause" | "listenEnd" => play.pause(position, now),
                        "listenResume" => play.resume(position, now),
                        _ => play.seek(ms("fromMs").unwrap_or_default(), position, now),
                    }
                    self.heard_at = now;
                    self.count(now);
                }
                // After the message, so that a pause or end counts only as far as the song moved: a song stalled
                // before it is not shown early, and one paused or ended right at 30 seconds is still shown.
                self.announce(now, now_secs, &mut out);
                if ours && kind == "listenEnd" {
                    self.play = None;
                }
            }
            _ => {}
        }
        self.send(now, now_secs, &mut out);
        out
    }

    fn account_request(&mut self, id: u64, action: Option<&str>, now: Instant, out: &mut Out) {
        match action {
            Some("signIn") if self.service.is_some() && self.key().is_none() => {
                self.sign_in = None;
                self.asking = Some(id);
                out.calls.push(Call::Token);
                return;
            }
            Some("signOut") => {
                self.asking = None;
                // Cancel only drops the sign-in that waits. Disconnect removes everything.
                if self.sign_in.take().is_none() && self.store.forget().is_err() {
                    out.frames
                        .push(json!({"type": "error", "id": id, "code": "failed"}));
                    return;
                }
                self.play = None;
            }
            Some("status") => {
                if let Some(sign_in) = &mut self.sign_in {
                    if now.saturating_duration_since(sign_in.since) >= SIGN_IN_WAIT {
                        self.sign_in = None;
                    } else if sign_in
                        .asked
                        .is_none_or(|at| now.saturating_duration_since(at) >= ASK_EVERY)
                    {
                        sign_in.asked = Some(now);
                        out.calls.push(Call::Session(sign_in.token.clone()));
                    }
                }
            }
            _ => {}
        }
        out.frames.push(self.account(id));
        // A sign-in Last.fm refused earlier: the row says to connect again.
        if action == Some("status")
            && self.sign_in.is_none()
            && self.store.session.as_ref().is_some_and(|s| s.key.is_none())
        {
            out.frames.push(json!({"type": "signedOut"}));
        }
    }

    /// Last.fm's answer to one of the calls.
    pub fn answer(&mut self, answer: Answer, now: Instant, now_secs: u64) -> Out {
        let mut out = Out::default();
        match answer {
            Answer::Token(result) => {
                if let Some(id) = self.asking.take() {
                    match result {
                        Ok(token) => {
                            self.sign_in = Some(SignIn {
                                token,
                                since: now,
                                asked: Some(now),
                            });
                            out.frames.push(self.account(id));
                        }
                        Err(_) => out
                            .frames
                            .push(json!({"type": "error", "id": id, "code": "offline"})),
                    }
                }
            }
            Answer::Session(token, result) => {
                // Only for the sign-in that still waits: not one that was cancelled.
                if self.sign_in.as_ref().is_some_and(|s| s.token == token) {
                    match result {
                        Ok((name, key)) => {
                            self.sign_in = None;
                            if self.store.sign_in(name, key).is_ok() {
                                self.wait = Duration::ZERO;
                                self.held_until = now;
                                self.owed = !self.store.waiting.is_empty();
                            }
                        }
                        Err(Error::Refused | Error::Session) => self.sign_in = None,
                        Err(Error::NotAllowedYet | Error::Later | Error::RateLimited) => {}
                    }
                }
            }
            Answer::NowPlaying(result) => match result {
                Err(Error::Session) => self.refused(&mut out),
                Err(Error::RateLimited) => {
                    self.store.pause_now_playing(now_secs);
                    self.hold(LIMITED, now);
                }
                _ => {}
            },
            Answer::Scrobbled(sent, result) => {
                self.sending = false;
                match result {
                    // What Last.fm calls badly formed stays that way, so it goes like what it took.
                    Ok(()) | Err(Error::Refused | Error::NotAllowedYet) => {
                        self.store.sent(&sent);
                        self.wait = Duration::ZERO;
                        self.owed &= !self.store.waiting.is_empty();
                    }
                    Err(Error::Session) => self.refused(&mut out),
                    Err(Error::RateLimited) => {
                        self.owed = true;
                        self.store.pause_now_playing(now_secs);
                        self.hold(LIMITED, now);
                    }
                    Err(Error::Later) => {
                        self.owed = true;
                        self.hold(RETRY, now);
                    }
                }
            }
        }
        self.send(now, now_secs, &mut out);
        out
    }

    fn refused(&mut self, out: &mut Out) {
        self.store.refused();
        out.frames.push(json!({"type": "signedOut"}));
    }

    fn hold(&mut self, (first, longest): (Duration, Duration), now: Instant) {
        self.wait = (self.wait * 2).clamp(first, longest);
        self.held_until = now + spread(self.wait);
    }

    /// Shows the play on Last.fm as playing now, once, after it has been heard for 30 seconds: only when Banana asked
    /// for it, not while a call waits, and not for a day after Last.fm asked for quiet. The plays go first.
    fn announce(&mut self, now: Instant, now_secs: u64, out: &mut Out) {
        let Some(play) = self.play.as_mut() else {
            return;
        };
        if play.take_announce(now)
            && let Some(key) = self.key()
            && self.wait.is_zero()
            && !self.store.now_playing_paused(now_secs)
        {
            let song = self.play.as_ref().map(|play| play.song.clone());
            out.calls
                .extend(song.map(|song| Call::NowPlaying(key, song)));
        }
    }

    fn count(&mut self, now: Instant) {
        if let Some(play) = &mut self.play
            && play.count(now)
        {
            let waiting = Waiting {
                song: play.song.clone(),
                at: play.started_at,
            };
            // Written at once, so that it survives a crash.
            if self.store.session.is_some() {
                self.store.push(waiting);
            }
        }
    }

    /// Music is being heard, as far as Banana said.
    fn playing(&self) -> bool {
        self.play.as_ref().is_some_and(|play| play.due().is_some())
    }

    fn batch(&mut self, now_secs: u64) -> Option<Call> {
        let key = self.key()?;
        self.store.drop_old(now_secs);
        let count = self.store.waiting.len().min(MAX_BATCH);
        (count > 0).then(|| Call::Scrobble(key, self.store.waiting[..count].to_vec()))
    }

    /// Sends what waits, when there is enough of it, the music has stopped or it is owed from before.
    fn send(&mut self, now: Instant, now_secs: u64, out: &mut Out) {
        if self.sending || now < self.held_until || self.store.waiting.is_empty() {
            return;
        }
        let quiet = !self.playing() && now.saturating_duration_since(self.heard_at) >= QUIET;
        if !(self.owed || quiet || self.store.waiting.len() >= SEND_AT) {
            return;
        }
        if let Some(call) = self.batch(now_secs) {
            self.sending = true;
            out.calls.push(call);
        }
    }

    /// Time has passed: a play may count now, and what waits may be due.
    pub fn tick(&mut self, now: Instant, now_secs: u64) -> Out {
        self.count(now);
        let mut out = Out::default();
        self.announce(now, now_secs, &mut out);
        self.send(now, now_secs, &mut out);
        out
    }

    /// When [`App::tick`] should next be called, at the latest.
    pub fn next_tick(&self, now: Instant) -> Option<Instant> {
        let due = self.play.as_ref().and_then(Play::due);
        let announce = self.play.as_ref().and_then(Play::announce_due);
        let send =
            (!self.sending && self.key().is_some() && !self.store.waiting.is_empty()).then(|| {
                let quiet = self.heard_at + QUIET;
                let wanted = if self.owed || self.store.waiting.len() >= SEND_AT {
                    now
                } else {
                    quiet
                };
                // Never in a tight loop: a song playing moves `quiet` on only when Banana says something.
                wanted
                    .max(self.held_until)
                    .max(now + Duration::from_secs(1))
            });
        due.into_iter().chain(announce).chain(send).min()
    }

    /// Banana is closing: the last chance to send before the next start.
    pub fn last_call(&mut self, now: Instant, now_secs: u64) -> Option<Call> {
        self.count(now);
        if self.sending || (!self.wait.is_zero() && now < self.held_until) {
            return None;
        }
        self.batch(now_secs)
    }
}
