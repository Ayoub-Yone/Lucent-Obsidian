//! Providers with no UI toolkit: they reach the app through `host::HostRef`.

pub mod accounts;
pub mod api_poller;
pub mod chat;
pub mod clip;
mod docker;
pub mod ical_parser;
pub mod local_ai;
mod lyric_sources;
pub mod lyrics;
pub mod mood;
pub mod prayer_times;
mod pull_requests;
pub mod queue;
pub mod rates;
pub mod site_icon;
pub mod spotifast;
pub mod sun;
mod tailscale;
pub mod tools;
pub mod trends;
