// SPDX-License-Identifier: GPL-2.0-or-later
//! `arena sweep`: bring the root's derived state back in line with its installed
//! records.
//!
//! One run, under the state lock: finish an interrupted merge/remove (journal
//! recovery), sweep leftovers from `var/lib/arena/tmp`, then re-derive every
//! trigger over the whole root — the module index of every `/lib/modules/<kver>`
//! (or its sweep and the `<kver>` directory when no module is left), the kernel
//! link, `/etc/alternatives`, and systemd preset enablement. Nothing is installed
//! or removed: it is the maintenance verb for state that drifted, or for a root
//! whose files were edited without arena.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::error::Result;
use crate::journal::{self, RecoveryReport};
use crate::kernel_link;
use crate::lock;
use crate::merge::{self, Triggers};

/// What one `arena sweep` did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SweepReport {
    /// The interrupted operation completed first, if there was one.
    pub recovered: Option<RecoveryReport>,
    /// Leftover entries removed from `var/lib/arena/tmp`.
    pub leftovers: usize,
    /// `/lib/modules/<kver>` directories looked at (root-relative).
    pub module_dirs: Vec<String>,
    /// Module directories removed because the sweep left them empty.
    pub removed_dirs: Vec<String>,
    /// Every trigger's report, as a merge or remove would have produced it.
    pub triggers: Triggers,
}

/// Every module directory present on the root: `usr/lib/modules/<kver>` and
/// `lib/modules/<kver>` where `<kver>` is a well-formed release name.
fn module_dirs(root: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for base in ["usr/lib/modules", "lib/modules"] {
        let dir = root.join(base);
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for ent in rd.flatten() {
            let name = ent.file_name();
            let Some(name) = name.to_str() else { continue };
            if !kernel_link::is_kver(name) {
                continue;
            }
            match fs::metadata(ent.path()) {
                Ok(md) if md.is_dir() => {
                    out.insert(format!("{base}/{name}"), name.to_string());
                }
                _ => {}
            }
        }
    }
    out
}

/// Run the sweep. Holds the state lock for the whole run.
pub fn sweep(root: &Path, booted: Option<&str>) -> Result<SweepReport> {
    let _guard = lock::lock(root)?;

    // Count leftovers before recover() clears them: with no journal pending,
    // recover() sweeps the staging directory itself and reports nothing.
    let (recovered, leftovers) = if journal::journal_path(root).exists() {
        (journal::recover(root, booted)?, journal::sweep(root)?)
    } else {
        let n = journal::sweep(root)?;
        (journal::recover(root, booted)?, n)
    };

    let kvers = module_dirs(root);
    let triggers = merge::run_triggers(root, booted, &kvers);

    // A `<kver>` directory left with no module and no index files may be empty
    // now: remove it when it is.
    let mut removed_dirs = Vec::new();
    for sw in &triggers.module_sweep {
        let full = root.join(&sw.dir);
        match fs::remove_dir(&full) {
            Ok(()) => removed_dirs.push(sw.dir.clone()),
            Err(_) => {}
        }
    }

    Ok(SweepReport {
        recovered,
        leftovers,
        module_dirs: kvers.keys().cloned().collect(),
        removed_dirs,
        triggers,
    })
}
