//! `banana-lastfm`: stdio add-on for Banana. Speaks the protocol of Banana's `docs/addons.md`. Only frames go to
//! standard output.

use banana_lastfm::api::Service;
use banana_lastfm::app::{Answer, App, Call, Out, perform};
use banana_lastfm::frames;
use banana_lastfm::store::Store;
use serde_json::Value;
use std::io::{self, BufReader};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Banana gives an add-on a second to end.
const LAST_SEND: Duration = Duration::from_millis(700);

enum Event {
    Banana(Value),
    LastFm(Answer),
    /// Banana said `shutdown`, or its end of the pipe closed.
    Leave,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Writes the frames and starts the calls. False when Banana is gone.
fn carry_out(out: Out, service: Option<&Service>, events: &Sender<Event>) -> bool {
    let mut stdout = io::stdout().lock();
    for frame in out.frames {
        if frames::write(&mut stdout, &frame).is_err() {
            return false;
        }
    }
    for call in out.calls {
        if let Some(service) = service.cloned() {
            let events = events.clone();
            thread::spawn(move || {
                let _ = events.send(Event::LastFm(perform(&service, call)));
            });
        }
    }
    true
}

fn send_last(service: Service, call: Call, store: &mut Store) {
    let (done, answer) = mpsc::channel();
    thread::spawn(move || {
        let _ = done.send(perform(&service, call));
    });
    if let Ok(Answer::Scrobbled(sent, Ok(()))) = answer.recv_timeout(LAST_SEND) {
        store.sent(&sent);
    }
}

/// Debug builds made with `BANANA_LASTFM_STAND_IN=1` only: writes down what Banana said, for a check in a test copy.
#[cfg(debug_assertions)]
fn stand_in_heard(dir: &std::path::Path, message: &Value) {
    use std::io::Write as _;
    if option_env!("BANANA_LASTFM_STAND_IN") != Some("1") {
        return;
    }
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("stand-in-heard.jsonl"))
    {
        let _ = writeln!(log, "{message}");
    }
}

fn main() -> ExitCode {
    let Some(dir) = std::env::var_os("BANANA_ADDON_DATA")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
    else {
        eprintln!("banana-lastfm: BANANA_ADDON_DATA is not set");
        return ExitCode::from(1);
    };
    let service = Service::built();
    let mut app = App::new(service.clone(), Store::open(&dir), Instant::now());
    let (events, incoming) = mpsc::channel();
    let banana = events.clone();
    #[cfg(debug_assertions)]
    let dir_for_log = dir.clone();
    thread::spawn(move || {
        let mut input = BufReader::new(io::stdin());
        while let Ok(Some(message)) = frames::read(&mut input) {
            #[cfg(debug_assertions)]
            stand_in_heard(&dir_for_log, &message);
            if message["type"] == "shutdown" || banana.send(Event::Banana(message)).is_err() {
                break;
            }
        }
        let _ = banana.send(Event::Leave);
    });
    loop {
        let now = Instant::now();
        let next = match app.next_tick(now) {
            Some(at) => incoming.recv_timeout(at.saturating_duration_since(now)),
            None => incoming.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let now = Instant::now();
        let out = match next {
            Ok(Event::Banana(message)) => app.message(&message, now, now_secs()),
            Ok(Event::LastFm(answer)) => app.answer(answer, now, now_secs()),
            Err(RecvTimeoutError::Timeout) => app.tick(now, now_secs()),
            Ok(Event::Leave) | Err(RecvTimeoutError::Disconnected) => break,
        };
        if !carry_out(out, service.as_ref(), &events) {
            break;
        }
    }
    if let (Some(call), Some(service)) = (app.last_call(Instant::now(), now_secs()), service) {
        send_last(service, call, &mut app.store);
    }
    ExitCode::SUCCESS
}
