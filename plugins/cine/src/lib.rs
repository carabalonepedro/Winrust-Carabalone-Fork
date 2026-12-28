//! What finds films and brings them to a player, without a window of its own.
//!
//! It is neutral: only the official catalogue of Stremio comes with it. Where films are found is up to the addons the
//! user registers. Services with copy protection are only pointed to, never read.
pub mod addon;
pub mod desk;
pub mod drive;
mod fetch;
pub mod keep;
pub mod people;
pub mod place;
pub mod queue;
pub mod serve;
pub mod shelf;
pub mod told;
pub mod torrent;
pub mod words;
