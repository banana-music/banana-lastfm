An optional add-on for [Banana](https://github.com/banana-music/banana) that scrobbles the Apple Music and Spotify songs you play to your Last.fm account.

> [!NOTE]
> It needs Banana 0.2.0 or newer.

## What it does

- Connect your Last.fm account from Banana's Settings, under Integrations. You sign in and allow the add-on on Last.fm's own page in your browser.
- Scrobble songs you play for half their length or 4 minutes, whichever comes first. Songs of 30 seconds or less don't count, and neither do pauses or parts you skip.
- Send scrobbles in groups: when 10 are waiting, after 5 minutes without music, and when Banana closes or starts again. They can reach your profile late.
- Keep plays that could not be sent, such as while you're offline, and send them later. It keeps the newest 1,400, for at most 14 days.
- Show on Last.fm the song playing now, once you've heard 30 seconds of it. Pauses don't count toward those 30 seconds, and neither do parts you skip, so a song you skip early is never shown. This happens whenever Last.fm is on in Banana; turning Last.fm off stops it.

Banana tells the add-on only about songs from Apple Music and from the Spotify add-on: the artist, title, album and length, when the song started, and when you pause, resume, skip ahead or stop.

## Install

This works in Banana on Windows x64. A release that has the file `banana-lastfm-macos` also holds the add-on for Macs with Apple silicon, from macOS 15 on. The steps are the same in a Banana for Mac that offers this add-on.

1. In Banana, open Settings, then Integrations.
2. Find Last.fm and press Install.
3. Press Connect and allow the add-on on Last.fm's page.

**Disconnect** deletes the sign-in, your Last.fm user name and the plays still waiting. **Uninstall** also removes the add-on and its data folder. What Last.fm already has stays there until you delete it on Last.fm, where you can also take away the add-on's access.

## What it sends to Last.fm

Only these API methods are used, all over HTTPS to `ws.audioscrobbler.com`:

| Method | When | What it carries |
|---|---|---|
| `auth.getToken`, `auth.getSession` | While you connect | The add-on's API key and the sign-in token |
| `track.scrobble` | In groups of up to 50 | Artist, title, album, length and start time of each play, with your session key |
| `track.updateNowPlaying` | Once a song has been heard for 30 seconds, when Banana asks for it (it does whenever Last.fm is on) | Artist, title, album and length, with your session key |

Last.fm sees your IP address and ordinary request details, and handles all of this under its own [privacy policy](https://www.last.fm/legal/privacy).

## Requests and limits

Last.fm allows one developer's key about 50,000 requests a month across all of its users. Grouped sending keeps one listener at about 60 to 120 requests a month for 20 songs a day, plus up to about 600 for showing the song playing now. Songs skipped in their first 30 seconds cost nothing.

When Last.fm answers "too many requests", the song playing now is the first thing to stop: the add-on doesn't send it for 24 hours, even if Banana restarts. Plays keep counting and wait on this PC, and the add-on tries again after at least 7 minutes and up to 9 hours. A play can wait up to 14 days, the oldest Last.fm still takes, and the list holds 1,400 plays, enough for two weeks of 100 songs a day. After a failed call it waits at least 30 seconds, and up to 90 minutes after many. Each wait is spread so that many copies don't ask at once.

## For developers

`addon.json` declares `["account", "listen"]`. The messages are described in Banana's `docs/addons.md`. What the add-on keeps lives in `BANANA_ADDON_DATA`: `session.json` (user name and session key), `waiting.json` (plays not sent yet) and, after a "too many requests" answer, `now-playing-paused.json` (when the song playing now may be sent again). Disconnect leaves that last file, since Last.fm's limit belongs to the key and not to the account; Uninstall removes it with the folder. On a Mac only the listener can open these files.

The release build takes Last.fm's API key and shared secret from `BANANA_LASTFM_API_KEY` and `BANANA_LASTFM_SECRET` at compile time. A build without them can't connect. A debug build can talk to a stand-in server on this PC instead: set `BANANA_LASTFM_TEST_URL` to `http://127.0.0.1:<port>`. Banana's sandbox can't reach a server on the same PC, so for a check inside Banana, build a debug copy with `BANANA_LASTFM_STAND_IN=1`. It then answers its own calls and writes them, and what Banana told it, to `stand-in-calls.jsonl` and `stand-in-heard.jsonl` in its data folder. A file `stand-in-offline`, `stand-in-refuse` or `stand-in-limited` there makes it answer as if Last.fm were down, had withdrawn the key, or got too many requests.

## Build and test

Building needs Rust (`rust-toolchain.toml` pins 1.97.1), with the MSVC toolchain on Windows x64 or Apple's command line tools on a Mac with Apple silicon. The release tools need Node.js 22. All tests run offline, against a stand-in server where they need one.

```
cargo fmt --all --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
node --test tools/release-tools.test.mjs
```

On a Mac, this builds the program for macOS as a release does. The script checks that it starts and needs nothing that macOS doesn't have:

```
bash scripts/build-macos.sh
```

## Releases

Pushing a tag matching `v<version>` (for example `v0.1.0`) runs `.github/workflows/release.yml` as three jobs. Every GitHub Action is pinned to a full commit SHA, and the compiler is pinned in `rust-toolchain.toml`.

1. The `build` job runs on `windows-latest` with read-only permissions. It runs `cargo test --locked`, checks the licence list, builds `banana-lastfm.exe` in release mode and uploads only the executable. Only the build step gets the repository secrets `LASTFM_API_KEY` and `LASTFM_SHARED_SECRET`, and it fails without them.
2. The `build-macos` job runs the same tests on `macos-15`, also with read-only permissions. `scripts/build-macos.sh` builds and checks `banana-lastfm-macos`. Its build step gets the same two secrets and fails without them too.
3. The `release` job runs on `windows-latest` in the protected `release-sign` environment, and only when both builds passed. It stages the programs and `addon.json`, writes a file list for each system, signs the exact bytes of each list with Ed25519 into its `.sig`, checks the signatures against `BANANA_ADDON_PUBLIC_KEY` and uploads those eight files plus `THIRD-PARTY-LICENSES.txt` as a draft release, to be published by hand.

| | Windows | macOS |
|---|---|---|
| File list | `banana-addon.json` | `banana-addon-macos.json` |
| Signature | `banana-addon.json.sig` | `banana-addon-macos.json.sig` |
| Manifest, installed as `addon.json` | `addon.json` | `addon-macos.json` |
| Program | `banana-lastfm.exe`, installed as `bin/banana-lastfm.exe` | `banana-lastfm-macos`, installed as `bin/banana-lastfm` |

`addon-macos.json` is made from `addon.json` during the release. Only the path of the program differs, so `addon.json` is the one manifest to edit.

`BANANA_ADDON_SIGNING_KEY` holds the 32-byte Ed25519 seed as 64 hex characters or base64. `BANANA_ADDON_PUBLIC_KEY` holds the matching public key in the same format.

For a local dry run of the Windows files, run `powershell -File scripts/make-release.ps1`. Output lands in `dist/` and nothing is uploaded.

## Licences

[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt) lists every crate built into the program for Windows or the one for macOS, with its licence text. Each release carries a copy. After a change to `Cargo.lock`, write it again:

```
cargo metadata --format-version 1 --locked --filter-platform x86_64-pc-windows-msvc > target/windows.json
cargo metadata --format-version 1 --locked --filter-platform aarch64-apple-darwin > target/macos.json
node tools/third-party-licenses.mjs target/windows.json target/macos.json THIRD-PARTY-LICENSES.txt
```

CI and the release build fail when the file is out of date.

Last.fm and AudioScrobbler are trademarks of Last.fm Ltd. This add-on is not made or endorsed by Last.fm.
