// SPDX-License-Identifier: GPL-2.0-or-later
//! Compatibility front-end. The implementation lives in arena::loadout.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match arena::loadout::run_cli(&args, None, "tcfg", env!("CARGO_PKG_VERSION")) {
        Ok(code) => std::process::exit(code),
        Err(error) => {
            eprintln!("tcfg: {error}");
            std::process::exit(1);
        }
    }
}
