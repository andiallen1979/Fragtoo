// SPDX-License-Identifier: GPL-2.0-or-later
//! The fragtoo package manager (arena).
//!
//! What is in the crate so far:
//!
//! - module_index — the module-index trigger: rewrites the text index files of
//!   a /lib/modules/<kver> directory from the modules themselves (.modinfo,
//!   __ksymtab_strings) — no external tool.
//! - kernel_link — the active kernel link /usr/src/linux: follows the booted
//!   kernel's headers tree (usr/src/linux-headers-<kver>), with an override
//!   (arena kernel use <kver>, cleared by use --booted).
//! - installed — the installed-state database: one JSON record per installed
//!   package under var/lib/arena/installed/<category>/<package>.json.
//! - build — resolves atoms against a verified channel, downloads and verifies signed nades,
//!   then delegates each package to the journalled merge path.
//! - loadout — the builder-side target curation CLI and canonical design renderer;
//!   tcfg is retained as a compatibility front end.
//! - merge — the merge path (a binary nade's files into the root, the state
//!   record, then the triggers) and the remove path (files, record, triggers).
//! - lock — the state lock: one flock on var/lib/arena/lock, held by every
//!   operation that changes the root.
//! - journal — the intent journal: the plan of a merge or remove written
//!   durably before the first change, rolled forward by journal::recover if
//!   the process dies half-way, plus the sweep of leftovers.
//! - pak — validation of the source-pak descriptor and its declared recipe,
//!   eclass and distfile inputs.
//! - buildenv — deterministic process environment construction from a validated
//!   source pak; the future runner must consume it as the unprivileged builder.
//!
//! The binary (src/main.rs) carries the kernel, build (merge a nade) and
//! frag (remove a package) verbs. See PLAN.md in the workspace root.

pub mod alternatives;
pub mod build;
pub mod loadout;
pub mod channel;
pub mod config;
pub mod depends;
pub mod error;
pub mod installed;
pub mod journal;
pub mod kernel_link;
pub mod install_meta;
pub mod install_shim;
pub mod lock;
pub mod merge;
pub mod module_index;
pub mod pak;
pub mod presets;
mod pak_manifest;
pub mod resolve;
pub mod sweep;

pub use error::{Error, Result};
