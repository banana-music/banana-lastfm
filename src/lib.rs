//! The Last.fm add-on for Banana. Banana says what plays from Apple Music and Spotify (`listen`); this decides what
//! counts as a listen, keeps what could not be sent yet and sends it in groups, because Last.fm allows one developer's
//! key few requests for all of its users together.

pub mod api;
pub mod app;
pub mod frames;
pub mod play;
pub mod store;
