//! The heart of a song. On Windows Lucent presses the player's own button through UI Automation; players tell nothing of
//! it on D-Bus.

use super::media_smtc::MediaState;

pub fn of(_m: &MediaState) -> Option<bool> {
    None
}

pub fn now(_m: &MediaState) {}

pub fn press() -> Result<bool, String> {
    Err("this player does not share its favourites on Linux".into())
}
