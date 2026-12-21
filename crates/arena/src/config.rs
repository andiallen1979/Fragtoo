// SPDX-License-Identifier: GPL-2.0-or-later
//! Client configuration: `<root>/etc/arena/arena.conf` (`KEY="value"` lines).
//!
//! A plain fragtoo machine carries only what the normal path needs:
//!
//! - `CHANNEL="kevin/0.0.1"` — the channel this machine follows (`<target>/<ver>`).
//! - `SITE="https://…"` (or a directory, or `file://…`) — where the channel's
//!   site lives (`channels.json` and what it points at), read by `arena sync`.
//! - `FINGERPRINT="<64 hex>"` — optional pin: the channel's fingerprint digest
//!   (`channel::fingerprint_digest`). A sync or plan that finds another digest
//!   refuses instead of silently changing the platform contract.
//!
//! The grammar is the same `VAR="value"` grammar as the builder's make.conf
//! (`tcore::makeconf::parse_vars`); a missing file is an empty configuration.

use std::path::{Path, PathBuf};

/// Where the client's arena.conf lives, relative to a root.
pub const CONF_PATH: &str = "etc/arena/arena.conf";

/// The values the client verbs read from `arena.conf`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Config {
    pub channel: Option<String>,
    pub site: Option<String>,
    pub fingerprint: Option<String>,
}

/// `<root>/etc/arena/arena.conf`.
pub fn conf_path(root: &Path) -> PathBuf {
    root.join(CONF_PATH)
}

/// Read `<root>/etc/arena/arena.conf`; a missing file gives all-`None`.
pub fn read(root: &Path) -> Config {
    let vars = tcore::makeconf::read_vars(&conf_path(root));
    let get = |key: &str| {
        tcore::makeconf::get(&vars, key)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    Config {
        channel: get("CHANNEL"),
        site: get("SITE"),
        fingerprint: get("FINGERPRINT"),
    }
}
