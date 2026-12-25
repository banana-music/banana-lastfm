//! How long a song was really heard, and when that makes it a listen by Last.fm's rule: longer than 30 seconds, and
//! heard for half its length or 4 minutes, whichever comes first.

use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

const MIN_SONG_MS: u32 = 30_000;
const MAX_NEEDED_MS: u64 = 240_000;
/// How long a song has to be heard before it is shown on Last.fm as playing now. Songs skipped before that cost
/// Last.fm's key no request; a pause stops the clock, and a jump ahead isn't heard.
pub const NOW_PLAYING_AFTER: Duration = Duration::from_secs(30);
/// The longest artist, title or album kept. Longer ones are cut, so that two weeks of plays always fit on disk.
pub const MAX_TEXT_CHARS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Song {
    pub artist: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

/// One play Banana told about.
#[derive(Debug)]
pub struct Play {
    pub id: u64,
    pub song: Song,
    /// Seconds since 1970.
    pub started_at: u64,
    /// Where the part being heard began, and when. None while paused.
    part: Option<(u32, Instant)>,
    heard: Duration,
    counted: bool,
    /// Banana asked for this play to be shown as playing now, and it hasn't been yet.
    announce: bool,
}

impl Play {
    pub fn new(
        id: u64,
        song: Song,
        started_at: u64,
        position_ms: u32,
        now: Instant,
        announce: bool,
    ) -> Self {
        Self {
            id,
            song,
            started_at,
            part: Some((position_ms, now)),
            heard: Duration::ZERO,
            counted: false,
            announce,
        }
    }

    /// How long it has been heard by `now`, the part playing now included.
    fn heard_by(&self, now: Instant) -> Duration {
        self.heard
            + self.part.map_or(Duration::ZERO, |(_, since)| {
                now.saturating_duration_since(since)
            })
    }

    /// When it should be shown as playing now, if nothing changes.
    pub fn announce_due(&self) -> Option<Instant> {
        let (_, since) = self.part.filter(|_| self.announce)?;
        Some(since + NOW_PLAYING_AFTER.saturating_sub(self.heard))
    }

    /// True once, when it has been heard for [`NOW_PLAYING_AFTER`] and was asked to be shown.
    pub fn take_announce(&mut self, now: Instant) -> bool {
        let due = self.announce && self.heard_by(now) >= NOW_PLAYING_AFTER;
        self.announce &= !due;
        due
    }

    /// The part being heard ended at `position_ms`. It counts for no more than the clock says, nor than the song moved.
    pub fn pause(&mut self, position_ms: u32, now: Instant) {
        if let Some((from, since)) = self.part.take() {
            let moved = Duration::from_millis(u64::from(position_ms.saturating_sub(from)));
            self.heard += moved.min(now.saturating_duration_since(since));
        }
    }

    pub fn resume(&mut self, position_ms: u32, now: Instant) {
        if self.part.is_none() {
            self.part = Some((position_ms, now));
        }
    }

    pub fn seek(&mut self, from_ms: u32, position_ms: u32, now: Instant) {
        if self.part.is_some() {
            self.pause(from_ms, now);
            self.resume(position_ms, now);
        }
    }

    fn needed(&self) -> Option<Duration> {
        self.song
            .duration_ms
            .filter(|duration| *duration > MIN_SONG_MS)
            .map(|duration| Duration::from_millis(u64::from(duration / 2).min(MAX_NEEDED_MS)))
    }

    /// When the play will count if nothing changes.
    pub fn due(&self) -> Option<Instant> {
        let (_, since) = self.part.filter(|_| !self.counted)?;
        Some(since + self.needed()?.saturating_sub(self.heard))
    }

    /// True once, when the play has been heard long enough.
    pub fn count(&mut self, now: Instant) -> bool {
        if self.counted {
            return false;
        }
        let running = self.part.map_or(Duration::ZERO, |(_, since)| {
            now.saturating_duration_since(since)
        });
        let enough = self
            .needed()
            .is_some_and(|needed| self.heard + running >= needed);
        self.counted |= enough;
        enough
    }
}
