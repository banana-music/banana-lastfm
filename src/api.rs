//! The calls the add-on makes to Last.fm's API: signing in, scrobbling and "now playing". Nothing else is used.

use crate::play::Song;
use crate::store::Waiting;
use md5::{Digest, Md5};
use serde_json::Value;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::time::Duration;
use ureq::config::IpFamily;

const API_URL: &str = "https://ws.audioscrobbler.com/2.0/";
const SIGN_IN_URL: &str = "https://www.last.fm/api/auth";
const TIMEOUT: Duration = Duration::from_secs(10);
/// More than an answer about 50 plays.
const MAX_ANSWER_BYTES: u64 = 256 * 1024;
/// Banana's sandbox on the Mac refuses IPv6, and a refused address ends the call before the next one is tried.
const IP_FAMILY: IpFamily = if cfg!(target_os = "macos") {
    IpFamily::Ipv4Only
} else {
    IpFamily::Any
};

/// Why a call did not work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The session is no longer good: the listener has to connect again.
    Session,
    /// The listener has not allowed the token yet.
    NotAllowedYet,
    /// Too many requests. Wait long.
    RateLimited,
    /// Not reached, busy or down. The same call may work later.
    Later,
    /// Refused for what it holds. It would be refused again.
    Refused,
}

/// Where Last.fm is and the two values that name this add-on to it. A key of the listener's own could be put here
/// instead.
#[derive(Clone)]
pub struct Service {
    api_url: String,
    key: String,
    secret: String,
    agent: ureq::Agent,
    /// Debug builds only: a stand-in Last.fm in this folder instead of the network (see [`Service::built`]).
    #[cfg(debug_assertions)]
    desk: Option<std::path::PathBuf>,
}

/// The key and secret this build was made with: letters and digits.
fn usable(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// A token from `auth.getToken`. Last.fm's are 32 characters of letters, digits, `-` and `_`.
fn usable_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// `value` as it may stand in a link's query: anything but letters, digits and `-._~` written as `%XX`.
fn query_value(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            text.push(char::from(byte));
        } else {
            let _ = write!(text, "%{byte:02X}");
        }
    }
    text
}

impl Service {
    /// The key and secret this build was made with (`BANANA_LASTFM_API_KEY`, `BANANA_LASTFM_SECRET`), or `None`.
    pub fn built() -> Option<Self> {
        // A debug build can talk to a stand-in on this PC instead, which needs no real key.
        #[cfg(debug_assertions)]
        if let Some(service) = std::env::var("BANANA_LASTFM_TEST_URL")
            .ok()
            .and_then(|url| Self::stand_in(&url))
        {
            return Some(service);
        }
        // Inside Banana's sandbox a stand-in on this PC can't be reached, so a debug build made with
        // `BANANA_LASTFM_STAND_IN=1` answers itself and writes each call to its data folder (`stand-in-calls.jsonl`).
        #[cfg(debug_assertions)]
        if option_env!("BANANA_LASTFM_STAND_IN") == Some("1") {
            let dir = std::env::var_os("BANANA_ADDON_DATA")?;
            let mut service = Self::new(String::new(), "testkey", "testsecret", false);
            service.desk = Some(dir.into());
            return Some(service);
        }
        let key = option_env!("BANANA_LASTFM_API_KEY")?.trim();
        let secret = option_env!("BANANA_LASTFM_SECRET")?.trim();
        (usable(key) && usable(secret)).then(|| Self::new(API_URL.into(), key, secret, true))
    }

    /// A stand-in on this PC, written `http://127.0.0.1:<port>`. Debug builds only.
    #[cfg(debug_assertions)]
    pub fn stand_in(url: &str) -> Option<Self> {
        let port = url.strip_prefix("http://127.0.0.1:")?;
        port.parse::<u16>().ok()?;
        let api_url = format!("{url}/2.0/");
        Some(Self::new(api_url, "testkey", "testsecret", false))
    }

    fn new(api_url: String, key: &str, secret: &str, https_only: bool) -> Self {
        Self {
            api_url,
            key: key.into(),
            secret: secret.into(),
            agent: ureq::Agent::config_builder()
                .https_only(https_only)
                .ip_family(IP_FAMILY)
                .max_redirects(0)
                .http_status_as_error(false)
                .timeout_global(Some(TIMEOUT))
                .user_agent(concat!("BananaLastfm/", env!("CARGO_PKG_VERSION")))
                .build()
                .new_agent(),
            #[cfg(debug_assertions)]
            desk: None,
        }
    }

    /// The page where the listener allows `token`.
    pub fn sign_in_url(&self, token: &str) -> String {
        format!(
            "{SIGN_IN_URL}?api_key={}&token={}",
            query_value(&self.key),
            query_value(token)
        )
    }

    /// The signed form of one method.
    fn form(&self, method: &str, mut params: Vec<(String, String)>) -> Vec<(String, String)> {
        params.push(("method".into(), method.into()));
        params.push(("api_key".into(), self.key.clone()));
        params.sort();
        let mut text = String::new();
        for (name, value) in &params {
            text.push_str(name);
            text.push_str(value);
        }
        text.push_str(&self.secret);
        let mut signature = String::with_capacity(32);
        for byte in Md5::digest(text.as_bytes()) {
            let _ = write!(signature, "{byte:02x}");
        }
        params.push(("api_sig".into(), signature));
        // Not part of the signature.
        params.push(("format".into(), "json".into()));
        params
    }

    fn post(&self, form: &[(String, String)]) -> io::Result<String> {
        #[cfg(debug_assertions)]
        if let Some(dir) = &self.desk {
            return Ok(stand_in_answer(dir, form));
        }
        let response = self
            .agent
            .post(&self.api_url)
            .send_form(form.iter().map(|(name, value)| (name, value)))
            .map_err(io::Error::other)?;
        let mut body = String::new();
        response
            .into_body()
            .into_reader()
            .take(MAX_ANSWER_BYTES)
            .read_to_string(&mut body)?;
        Ok(body)
    }

    /// Sends one method. The answer must hold `expected`.
    fn call(
        &self,
        method: &str,
        params: Vec<(String, String)>,
        expected: &str,
    ) -> Result<Value, Error> {
        let body = self
            .post(&self.form(method, params))
            .map_err(|_| Error::Later)?;
        read(&body, expected)
    }

    /// A token the listener is asked to allow.
    pub fn token(&self) -> Result<String, Error> {
        let answer = self.call("auth.getToken", Vec::new(), "token")?;
        answer["token"]
            .as_str()
            .filter(|token| usable_token(token))
            .map(str::to_owned)
            .ok_or(Error::Later)
    }

    /// The user name and session key, once the listener has allowed `token`.
    pub fn session(&self, token: &str) -> Result<(String, String), Error> {
        let params = vec![("token".into(), token.into())];
        let answer = self.call("auth.getSession", params, "session")?;
        let text = |name: &str| {
            answer["session"][name]
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= 128)
                .map(str::to_owned)
                .ok_or(Error::Later)
        };
        Ok((text("name")?, text("key")?))
    }

    pub fn now_playing(&self, session_key: &str, song: &Song) -> Result<(), Error> {
        let mut params = vec![("sk".into(), session_key.into())];
        fields(&mut params, song, "");
        self.call("track.updateNowPlaying", params, "nowplaying")
            .map(|_| ())
    }

    pub fn scrobble(&self, session_key: &str, plays: &[Waiting]) -> Result<(), Error> {
        let mut params = vec![("sk".into(), session_key.into())];
        for (index, play) in plays.iter().enumerate() {
            let at = format!("[{index}]");
            fields(&mut params, &play.song, &at);
            params.push((format!("timestamp{at}"), play.at.to_string()));
        }
        self.call("track.scrobble", params, "scrobbles").map(|_| ())
    }
}

fn read(body: &str, expected: &str) -> Result<Value, Error> {
    let answer: Value = serde_json::from_str(body).map_err(|_| Error::Later)?;
    match answer.get("error").and_then(Value::as_u64) {
        Some(9) => Err(Error::Session),
        Some(14) => Err(Error::NotAllowedYet),
        Some(29) => Err(Error::RateLimited),
        // Operation failed, service offline, temporarily unavailable.
        Some(8 | 11 | 16) => Err(Error::Later),
        // About this add-on's key or the call itself, not the plays in it: they must not be thrown away.
        Some(2 | 3 | 10 | 13 | 26) => Err(Error::Later),
        Some(_) => Err(Error::Refused),
        None if answer.get(expected).is_some() => Ok(answer),
        None => Err(Error::Later),
    }
}

/// The stand-in's answer to one call, which it also writes down. A file `stand-in-offline` in the folder makes it
/// answer as if Last.fm were down, `stand-in-refuse` as if the session key were withdrawn, and `stand-in-limited` with
/// "too many requests" for songs.
#[cfg(debug_assertions)]
fn stand_in_answer(dir: &std::path::Path, form: &[(String, String)]) -> String {
    use std::io::Write as _;
    let method = form
        .iter()
        .find(|(name, _)| name == "method")
        .map_or("", |(_, value)| value.as_str());
    let answer = if dir.join("stand-in-offline").exists() {
        r#"{"error":11,"message":"offline"}"#
    } else if dir.join("stand-in-refuse").exists() && method.starts_with("track.") {
        r#"{"error":9,"message":"invalid session"}"#
    } else if dir.join("stand-in-limited").exists() && method.starts_with("track.") {
        r#"{"error":29,"message":"rate limit exceeded"}"#
    } else {
        match method {
            // Shaped like Last.fm's own: 32 characters, with `-` and `_` among them.
            "auth.getToken" => r#"{"token":"stand-in_token-0123456789_abcdef"}"#,
            "auth.getSession" => {
                r#"{"session":{"name":"stand-in listener","key":"stand-in_session-key_0123456789"}}"#
            }
            "track.scrobble" => r#"{"scrobbles":{"@attr":{"accepted":1,"ignored":0}}}"#,
            _ => r#"{"nowplaying":{}}"#,
        }
    };
    let line = serde_json::json!({"form": form, "answer": answer});
    if let Ok(mut log) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("stand-in-calls.jsonl"))
    {
        let _ = writeln!(log, "{line}");
    }
    answer.to_owned()
}

/// The fields of one song, with `at` after each name in a batch.
fn fields(params: &mut Vec<(String, String)>, song: &Song, at: &str) {
    params.push((format!("artist{at}"), song.artist.clone()));
    params.push((format!("track{at}"), song.title.clone()));
    if let Some(album) = &song.album {
        params.push((format!("album{at}"), album.clone()));
    }
    if let Some(ms) = song.duration_ms {
        params.push((format!("duration{at}"), (ms / 1000).to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::{API_URL, Error, Service, query_value, read, usable, usable_token};
    use ureq::config::IpFamily;

    #[test]
    fn only_the_mac_leaves_ipv6_out() {
        let service = Service::new(API_URL.into(), "testkey", "testsecret", true);
        let family = service.agent.config().ip_family();
        #[cfg(target_os = "macos")]
        assert_eq!(family, IpFamily::Ipv4Only);
        #[cfg(not(target_os = "macos"))]
        assert_eq!(family, IpFamily::Any);
    }

    #[test]
    fn a_token_may_hold_dashes_and_underscores_and_nothing_that_changes_the_link() {
        for good in ["a1B2-c3D4_e5F6-g7H8_i9J0-k1L2_m3", "-_-_", "abc123"] {
            assert!(usable_token(good), "{good}");
        }
        for bad in [
            "",
            "abc&api_key=other",
            "abc def",
            "abc#x",
            "abc/../x",
            "é",
            &"a".repeat(65),
        ] {
            assert!(!usable_token(bad), "{bad}");
        }
        // The key and secret stay letters and digits.
        assert!(!usable("key-1"));
        assert_eq!(query_value("a1-_.~"), "a1-_.~");
        assert_eq!(query_value("a&b=c d"), "a%26b%3Dc%20d");
    }

    #[test]
    fn only_errors_about_the_plays_let_them_go() {
        for code in [2, 3, 8, 10, 11, 13, 16, 26] {
            let body = format!(r#"{{"error":{code},"message":"x"}}"#);
            assert_eq!(read(&body, "scrobbles"), Err(Error::Later), "{code}");
        }
        assert_eq!(read(r#"{"error":6}"#, "scrobbles"), Err(Error::Refused));
        assert_eq!(read(r#"{"error":9}"#, "scrobbles"), Err(Error::Session));
        assert_eq!(
            read(r#"{"error":29}"#, "scrobbles"),
            Err(Error::RateLimited)
        );
        assert_eq!(read("<html>", "scrobbles"), Err(Error::Later));
        assert!(read(r#"{"scrobbles":{}}"#, "scrobbles").is_ok());
    }
}
