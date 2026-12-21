// SPDX-License-Identifier: GPL-2.0-or-later
//! range — persistent stage3 and test chroots for fragtoo.

use std::path::{Path, PathBuf};
use std::time::Duration;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(message) => {
            eprintln!("range: {message}");
            std::process::exit(1);
        }
    }
}

fn print_help() {
    println!(
        "range {}\n\nusage:\n  range [--base DIR] list\n  range [--base DIR] init <name> --stage3 <archive.tar.xz> --src <dir> --distfiles <dir> --pkgdir <dir> [--platform <id>]\n  range [--base DIR] exec <name> [--cwd <guest-dir>] [--timeout <seconds>] -- <command> [args...]\n  range [--base DIR] destroy <name>\n  sudo range [--base DIR] mcp [--listen 127.0.0.1:8787] [--token-file /etc/arena/range-mcp.token] [--allowed-origin <origin>]...\n\ncommands:\n  list       list configured ranges and whether each root is present\n  init       unpack a local Gentoo stage3 archive into a new persistent range\n  exec       run one argv command in a private mount namespace and chroot\n  destroy    remove only a range's root/; keep range.conf and host source data\n  mcp        serve authenticated, stateless Streamable HTTP tools on loopback\n\ninit requires root and preserves numeric ownership and xattrs. exec requires root,\nCAP_SYS_ADMIN and CAP_SYS_CHROOT. Mounts live only in the command's private mount\nnamespace. The SRC, DISTFILES and PKGDIR host directories are bind-mounted at the\nsame absolute paths inside the chroot.\n\nThe first implementation accepts a local stage3 archive path. URL download and the\nStreamable HTTP MCP server are not part of this CLI slice.",
        env!("CARGO_PKG_VERSION")
    );
}

fn run(args: &[String]) -> Result<i32, String> {
    let mut base = range::default_base();
    let mut index = 0;
    if args.get(0).map(String::as_str) == Some("--base") {
        let value = args.get(1).ok_or("--base needs a directory")?;
        base = PathBuf::from(value);
        index = 2;
    } else if let Some(value) = args.get(0).and_then(|s| s.strip_prefix("--base=")) {
        base = PathBuf::from(value);
        index = 1;
    }

    let Some(command) = args.get(index).map(String::as_str) else {
        print_help();
        return Ok(0);
    };
    let rest = &args[index + 1..];

    match command {
        "help" | "-h" | "--help" => {
            print_help();
            Ok(0)
        }
        "version" | "--version" => {
            println!("range {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "list" => cmd_list(&base, rest),
        "init" => cmd_init(&base, rest),
        "exec" => cmd_exec(&base, rest),
        "destroy" => cmd_destroy(&base, rest),
        "mcp" => cmd_mcp(&base, rest),
        other => Err(format!("unknown command {other:?}; try 'range help'")),
    }
}

fn cmd_list(base: &Path, args: &[String]) -> Result<i32, String> {
    if !args.is_empty() {
        return Err("range list takes no arguments".into());
    }
    let ranges = range::list(base).map_err(|e| e.to_string())?;
    if ranges.is_empty() {
        println!("no ranges under {}", base.display());
        return Ok(0);
    }
    for item in ranges {
        println!(
            "{}  root={}  SRC={}  DISTFILES={}  PKGDIR={}  PLATFORM={}",
            item.name,
            if item.root_exists { "present" } else { "absent" },
            item.config.src.display(),
            item.config.distfiles.display(),
            item.config.pkgdir.display(),
            item.config.platform.as_deref().unwrap_or("(unset)")
        );
    }
    Ok(0)
}

fn cmd_init(base: &Path, args: &[String]) -> Result<i32, String> {
    let name = args.first().ok_or(
        "range init needs a name and --stage3, --src, --distfiles and --pkgdir",
    )?;
    let mut stage3 = None;
    let mut src = None;
    let mut distfiles = None;
    let mut pkgdir = None;
    let mut platform = None;
    let mut index = 1;
    while index < args.len() {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{key} needs a value"))?;
        match key {
            "--stage3" => stage3 = Some(PathBuf::from(value)),
            "--src" => src = Some(PathBuf::from(value)),
            "--distfiles" => distfiles = Some(PathBuf::from(value)),
            "--pkgdir" => pkgdir = Some(PathBuf::from(value)),
            "--platform" => platform = Some(value.clone()),
            other => return Err(format!("unknown range init option {other:?}")),
        }
        index += 2;
    }

    let root = range::init(
        base,
        name,
        stage3.as_deref().ok_or("range init needs --stage3")?,
        src.as_deref().ok_or("range init needs --src")?,
        distfiles
            .as_deref()
            .ok_or("range init needs --distfiles")?,
        pkgdir.as_deref().ok_or("range init needs --pkgdir")?,
        platform.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    println!("initialized range {name}");
    println!("  root: {}", root.display());
    println!("  config: {}", root.parent().unwrap().join("range.conf").display());
    println!("  stage3: unpacked with numeric ownership and xattrs");
    println!("  network: BHOST resolv.conf copied");
    Ok(0)
}

fn cmd_exec(base: &Path, args: &[String]) -> Result<i32, String> {
    let name = args.first().ok_or("range exec needs a range name")?;
    let mut cwd = None;
    let mut timeout = None;
    let mut index = 1;
    while index < args.len() && args[index] != "--" {
        let key = args[index].as_str();
        let value = args
            .get(index + 1)
            .ok_or_else(|| format!("{key} needs a value"))?;
        match key {
            "--cwd" => cwd = Some(value.clone()),
            "--timeout" => {
                let seconds = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid timeout {value:?}: expected seconds"))?;
                if seconds == 0 {
                    return Err("timeout must be greater than zero".into());
                }
                timeout = Some(Duration::from_secs(seconds));
            }
            other => return Err(format!("unknown range exec option {other:?}")),
        }
        index += 2;
    }
    if args.get(index).map(String::as_str) != Some("--") {
        return Err("range exec requires -- <command> [args...]".into());
    }
    let command = &args[index + 1..];
    if command.is_empty() {
        return Err("range exec requires a command after --".into());
    }

    let result = range::exec(base, name, command, cwd.as_deref(), timeout)
        .map_err(|e| e.to_string())?;
    print!("{}", result.stdout);
    eprint!("{}", result.stderr);
    if result.stdout_truncated {
        eprintln!("range: stdout truncated at 1 MiB");
    }
    if result.stderr_truncated {
        eprintln!("range: stderr truncated at 1 MiB");
    }
    if result.timed_out {
        eprintln!("range: command timed out after {} ms", result.duration_ms);
        return Ok(124);
    }
    Ok(result.exit_code.unwrap_or(1))
}

fn cmd_mcp(base: &Path, args: &[String]) -> Result<i32, String> {
    let mut listen = "127.0.0.1:8787".to_string();
    let mut token_file = PathBuf::from("/etc/arena/range-mcp.token");
    let mut origins = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let option = args[index].as_str();
        match option {
            "--listen" | "--token-file" | "--allowed-origin" => {
                let value = args.get(index + 1).ok_or_else(|| format!("{option} needs a value"))?;
                match option {
                    "--listen" => listen = value.clone(),
                    "--token-file" => token_file = PathBuf::from(value),
                    "--allowed-origin" => origins.push(value.clone()),
                    _ => unreachable!(),
                }
                index += 2;
            }
            other => return Err(format!("unknown range mcp option {other:?}")),
        }
    }
    range::mcp::serve(base, &listen, &token_file, &origins)?;
    Ok(0)
}

fn cmd_destroy(base: &Path, args: &[String]) -> Result<i32, String> {
    if args.len() != 1 {
        return Err("usage: range destroy <name>".into());
    }
    if range::destroy(base, &args[0]).map_err(|e| e.to_string())? {
        println!("destroyed range root for {}", args[0]);
        println!(
            "kept {}/range.conf and all host-side source/cache directories",
            base.join(&args[0]).display()
        );
    } else {
        println!("range {} has no root to destroy", args[0]);
    }
    Ok(0)
}
