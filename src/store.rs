//! What the add-on keeps in its sandbox folder: the sign-in, and the plays that could not be sent yet.

use crate::play::Song;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// The most plays kept: 14 days of 100 songs a day. The oldest goes first.
pub const MAX_WAITING: usize = 1_400;
/// The most Last.fm takes in one request.
pub const MAX_BATCH: usize = 50;
/// Last.fm ignores plays much older than this.
const MAX_AGE_SECS: u64 = 14 * 24 * 60 * 60;
/// A larger file is not read. [`MAX_WAITING`] plays with texts of [`crate::play::MAX_TEXT_CHARS`] fit, even when
/// every character is written as `\u0000`.
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// How long the song playing now is not shown after Last.fm said "too many requests".
pub const NOW_PLAYING_PAUSE_SECS: u64 = 24 * 60 * 60;
const SESSION: &str = "session.json";
const WAITING: &str = "waiting.json";
const PAUSED: &str = "now-playing-paused.json";

/// The sign-in. `key` is Last.fm's session key, a secret. It is gone, and the name stays, once Last.fm refused it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub name: String,
    pub key: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiting {
    #[serde(flatten)]
    pub song: Song,
    /// When the play started, in seconds since 1970.
    pub at: u64,
}

fn load<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let size = fs::metadata(path).ok()?.len();
    (size <= MAX_FILE_BYTES).then_some(())?;
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn save<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let temporary = path.with_extension("tmp");
    let bytes = serde_json::to_vec(value)?;
    create(&temporary)?.write_all(&bytes)?;
    fs::rename(&temporary, path)
}

/// A new, empty file that only the listener can open. macOS keeps other accounts out of the Library folder already, and
/// this way the file doesn't depend on that.
#[cfg(unix)]
fn create(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;
    // The mode counts only for a file that is made here, so one that a crash left behind goes first.
    remove(path)?;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// On Windows the folder is in the listener's profile, which is closed to other accounts.
#[cfg(not(unix))]
fn create(path: &Path) -> io::Result<fs::File> {
    fs::File::create(path)
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Deletes what a [`save`] left that never put its file in its place. `session.tmp` can hold the key.
fn remove_unfinished(dir: &Path) -> io::Result<()> {
    for name in [SESSION, WAITING] {
        remove(&dir.join(name).with_extension("tmp"))?;
    }
    Ok(())
}

pub struct Store {
    dir: PathBuf,
    pub session: Option<Session>,
    pub waiting: Vec<Waiting>,
    /// No song playing now is sent before this, in seconds since 1970.
    paused_until: u64,
}

impl Store {
    pub fn open(dir: &Path) -> Self {
        // After a crash in the first sign-in there is no Disconnect to press.
        let _ = remove_unfinished(dir);
        let mut waiting: Vec<Waiting> = load(&dir.join(WAITING)).unwrap_or_default();
        let over = waiting.len().saturating_sub(MAX_WAITING);
        waiting.drain(..over);
        Self {
            dir: dir.to_owned(),
            session: load(&dir.join(SESSION)),
            waiting,
            paused_until: load(&dir.join(PAUSED)).unwrap_or_default(),
        }
    }

    /// Last.fm said "too many requests": the song playing now is not sent for a day, also after a restart.
    pub fn pause_now_playing(&mut self, now: u64) {
        self.paused_until = now + NOW_PLAYING_PAUSE_SECS;
        let _ = save(&self.dir.join(PAUSED), &self.paused_until);
    }

    /// A pause that ends more than a day ahead is from a clock that was set back, and is over.
    pub fn now_playing_paused(&self, now: u64) -> bool {
        self.paused_until > now && self.paused_until - now <= NOW_PLAYING_PAUSE_SECS
    }

    /// Keeps a new sign-in. Plays that wait for another account are dropped.
    pub fn sign_in(&mut self, name: String, key: String) -> io::Result<()> {
        if self.session.as_ref().is_none_or(|old| old.name != name) {
            self.waiting.clear();
            self.save_waiting();
        }
        let session = Session {
            name,
            key: Some(key),
        };
        save(&self.dir.join(SESSION), &session)?;
        self.session = Some(session);
        Ok(())
    }

    /// Last.fm refused the key. The plays wait for the next sign-in to the same account.
    pub fn refused(&mut self) {
        if let Some(session) = &mut self.session {
            session.key = None;
            let _ = save(&self.dir.join(SESSION), session);
        }
    }

    /// Removes the sign-in and every waiting play. A pause of the song playing now stays: Last.fm's limit is the key's,
    /// not the account's, so connecting again does not end it. That file holds only a time.
    pub fn forget(&mut self) -> io::Result<()> {
        remove(&self.dir.join(SESSION))?;
        remove(&self.dir.join(WAITING))?;
        remove_unfinished(&self.dir)?;
        self.session = None;
        self.waiting.clear();
        Ok(())
    }

    pub fn push(&mut self, play: Waiting) {
        self.waiting.push(play);
        let over = self.waiting.len().saturating_sub(MAX_WAITING);
        self.waiting.drain(..over);
        self.save_waiting();
    }

    pub fn drop_old(&mut self, now: u64) {
        let before = self.waiting.len();
        self.waiting
            .retain(|play| now.saturating_sub(play.at) <= MAX_AGE_SECS);
        if self.waiting.len() != before {
            self.save_waiting();
        }
    }

    /// Takes away the plays of `sent`, which Last.fm has answered for.
    pub fn sent(&mut self, sent: &[Waiting]) {
        self.waiting.retain(|play| !sent.contains(play));
        self.save_waiting();
    }

    /// A list that cannot be written is still sent from memory while the add-on runs.
    fn save_waiting(&self) {
        let path = self.dir.join(WAITING);
        let _ = if self.waiting.is_empty() {
            remove(&path)
        } else {
            save(&path, &self.waiting)
        };
    }
}
