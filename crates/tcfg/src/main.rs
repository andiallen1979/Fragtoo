// SPDX-License-Identifier: GPL-2.0-or-later
//! tcfg — curates one target's Portage config layer (make.conf, package.*,
//! kernel/config.d, the local overlay) or the live HOST config.

use std::path::{Path, PathBuf};
use tcore::atom::{split_cpv, Atom};
use tcore::entries::{self, Entry, Kind};
use tcore::makeconf;
use tcore::stack::{self, Stack, Target};
use tcore::tree;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("tcfg: {e}");
            std::process::exit(1);
        }
    }
}

fn run(args: &[String]) -> Result<i32, String> {
    let mut root: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--root" {
            let v = args.get(i + 1).ok_or("--root needs a directory")?;
            root = Some(PathBuf::from(v));
            i += 2;
        } else if let Some(v) = args[i].strip_prefix("--root=") {
            root = Some(PathBuf::from(v));
            i += 1;
        } else {
            break;
        }
    }
    let rest = &args[i..];
    let stack = Stack::new(root);

    let Some(cmd) = rest.first() else {
        print_help();
        return Ok(0);
    };
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print_help();
            Ok(0)
        }
        "--version" | "version" => {
            println!("tcfg {}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        "list" => cmd_list(&stack),
        "new" => cmd_new(&stack, &rest[1..]),
        _ => {
            let target = stack.resolve(cmd)?;
            match rest.get(1).map(String::as_str) {
                None => cmd_show(&target, &[]),
                Some("show") => cmd_show(&target, &rest[2..]),
                Some("use") => cmd_use(&target, &rest[2..]),
                Some("kw") => cmd_tokens(&target, Kind::AcceptKeywords, &rest[2..]),
                Some("license") => cmd_tokens(&target, Kind::License, &rest[2..]),
                Some("mask") => cmd_simple(&target, Kind::Mask, &rest[2..]),
                Some("unmask") => cmd_simple(&target, Kind::Unmask, &rest[2..]),
                Some("env") => cmd_env(&target, &rest[2..]),
                Some("drop") => cmd_drop(&target, &rest[2..]),
                Some("why") => cmd_why(&target, &rest[2..]),
                Some("repo") => cmd_repo(&target),
                Some(other) => Err(format!("unknown verb '{other}' (try: tcfg help)")),
            }
        }
    }
}

fn print_help() {
    println!(
        "\
tcfg — curate a build target's Portage config layer

usage:
  tcfg [--root DIR] list
  tcfg [--root DIR] new <target> [--ver V]
  tcfg [--root DIR] <target> [show]               overview of the layer
  tcfg [--root DIR] <target> show <package>       entries matching a package
  tcfg [--root DIR] <target> use <atom> <flags…>  flag -flag -*
  tcfg [--root DIR] <target> kw <atom> <keywords…>   amd64 ~amd64 * ~* ** -token
  tcfg [--root DIR] <target> mask <atom>
  tcfg [--root DIR] <target> unmask <atom>
  tcfg [--root DIR] <target> license <atom> <licenses…>
  tcfg [--root DIR] <target> env <atom> <envfile…>
  tcfg [--root DIR] <target> drop <kind> <atom>
  tcfg [--root DIR] <target> why <package> [flag]
  tcfg [--root DIR] <target> repo                  path of the kept local overlay

<target> is a target in the stack, or HOST for the live /etc/portage.
A bare cat/pkg-1.2.3 is written as the minimal exact atom =cat/pkg-1.2.3;
>=  <=  ~  =*  are used only when written that way.

stack root: --root DIR, TCFG_ROOT, or {DEFAULT_ROOT}. HOST paths come from
TCFG_HOST_PORTAGE / TCFG_HOST_KERNEL (defaults /etc/portage, /etc/kernel/config.d).",
        DEFAULT_ROOT = stack::DEFAULT_ROOT
    );
}

fn rel(path: &Path, base: &Path) -> String {
    match path.strip_prefix(base) {
        Ok(p) => p.display().to_string(),
        Err(_) => path.display().to_string(),
    }
}

fn print_warnings(warns: &[String]) {
    for w in warns {
        eprintln!("tcfg: warning: {w}");
    }
}

fn cmd_list(stack: &Stack) -> Result<i32, String> {
    let list = stack.list();
    if list.is_empty() {
        println!(
            "no targets in {}  (create one with: tcfg new <target>)",
            stack.root.display()
        );
        return Ok(0);
    }
    for t in list {
        let ver = t.ver.as_deref().unwrap_or("-");
        println!(
            "{:<16} VER {:<12} {:>3} entries  {:>3} overlay ebuilds",
            t.name, ver, t.entries, t.ebuilds
        );
    }
    Ok(0)
}

fn cmd_new(stack: &Stack, args: &[String]) -> Result<i32, String> {
    let mut name: Option<&str> = None;
    let mut ver = String::from("0.1.0");
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--ver" {
            ver = args.get(i + 1).ok_or("--ver needs a value")?.clone();
            i += 2;
        } else if let Some(v) = a.strip_prefix("--ver=") {
            ver = v.to_string();
            i += 1;
        } else if name.is_none() {
            name = Some(a.as_str());
            i += 1;
        } else {
            return Err(format!("unexpected argument: {a}"));
        }
    }
    let name = name.ok_or("usage: tcfg new <target> [--ver V]")?;
    let t = stack.create(name, &ver)?;
    println!("created target {} (VER {})", t.name, ver);
    println!("  layer    {}", t.dir.display());
    if let Some(repo) = t.local_repo() {
        println!("  overlay  {}", repo.display());
    }
    Ok(0)
}

fn kernel_config_files(t: &Target) -> Vec<PathBuf> {
    tree::recursive_files(t.kernel_config_dir())
        .into_iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("config"))
        .collect()
}

fn cmd_show(target: &Target, args: &[String]) -> Result<i32, String> {
    let (entries, warns) = entries::read_all(&target.dir);
    print_warnings(&warns);
    if args.is_empty() {
        let vars = makeconf::read_vars(&target.make_conf);
        if target.is_host {
            println!("HOST  (live host config)");
        } else {
            println!("{}", target.name);
        }
        if let Some(v) = makeconf::get(&vars, "TARGET") {
            println!("  {:<22} {}", "TARGET", v);
        }
        if let Some(v) = makeconf::get(&vars, "VER") {
            println!("  {:<22} {}", "VER", v);
        }
        if let Some(v) = makeconf::get(&vars, "PKGDIR") {
            println!("  {:<22} {}", "PKGDIR", v);
        }
        println!("  {:<22} {}", "layer", target.dir.display());
        for k in Kind::ALL {
            let n = entries.iter().filter(|e| e.kind == k).count();
            if n > 0 {
                println!("  {:<22} {}", format!("{}/", k.dir_name()), n);
            }
        }
        println!(
            "  {:<22} {}",
            "kernel/config.d/",
            kernel_config_files(target).len()
        );
        if let Some(repo) = target.local_repo() {
            println!("  {:<22} {}", "repo/ (overlay)", repo.display());
            println!(
                "  {:<22} {}",
                "overlay ebuilds",
                stack::count_ebuilds(&repo)
            );
        }
        return Ok(0);
    }
    if args.len() > 1 {
        return Err("usage: tcfg <target> show [package]".into());
    }
    let input = &args[0];
    let (cat, pkg, ver) = candidate(input)?;
    let m: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.atom.matches(&cat, &pkg, ver.as_deref()))
        .collect();
    if m.is_empty() {
        println!("no entries match {input} for {}", target.name);
        return Ok(0);
    }
    println!(
        "{} entries matching {input} least → most specific:",
        m.len()
    );
    for k in Kind::ALL {
        let mut ks: Vec<&Entry> = m.iter().copied().filter(|e| e.kind == k).collect();
        if ks.is_empty() {
            continue;
        }
        entries::sort_by_specificity(&mut ks);
        println!("{}", k.dir_name());
        for e in ks {
            println!(
                "  {:<44} [{}:{}]",
                e.text(),
                rel(&e.file, &target.dir),
                e.line
            );
        }
    }
    Ok(0)
}

/// Accept an atom or a plain `cat/pkg[-ver]`, returning (cat, pkg, ver).
fn candidate(input: &str) -> Result<(String, String, Option<String>), String> {
    if let Ok(a) = Atom::parse(input) {
        if a.category != "*" {
            return Ok((a.category, a.package, a.version));
        }
    }
    split_cpv(input)
}

fn cmd_use(target: &Target, args: &[String]) -> Result<i32, String> {
    let (atom_s, flags) = args
        .split_first()
        .ok_or("usage: tcfg <target> use <atom> <flags…>")?;
    if flags.is_empty() {
        return Err("no USE flags given".into());
    }
    let atom = Atom::parse(atom_s)?;
    let existing = entries::find_entry(&target.dir, Kind::Use, &atom);
    let prev = existing.map(|e| e.tokens).unwrap_or_default();
    let new_tokens = entries::apply_use_tokens(&prev, flags)?;
    let out = entries::write_entry(&target.dir, Kind::Use, &atom, &new_tokens)?;
    let verb = if out.created {
        "created"
    } else if out.changed {
        "updated"
    } else {
        "unchanged"
    };
    println!(
        "{verb} {}: {}",
        rel(&out.file, &target.dir),
        entries::render_line(&atom, &new_tokens)
    );
    Ok(0)
}

fn cmd_tokens(target: &Target, kind: Kind, args: &[String]) -> Result<i32, String> {
    let (atom_s, toks) = args
        .split_first()
        .ok_or_else(|| format!("usage: tcfg <target> {} <atom> <values…>", kind.label()))?;
    if toks.is_empty() {
        return Err(format!("usage: tcfg <target> {} <atom> <values…>", kind.label()));
    }
    let atom = Atom::parse(atom_s)?;
    let mut tokens = entries::find_entry(&target.dir, kind, &atom)
        .map(|e| e.tokens)
        .unwrap_or_default();
    if kind == Kind::AcceptKeywords {
        // Portage semantics: ** * ~* arch ~arch, -tok removals, -*/** handling.
        tokens = entries::apply_keyword_tokens(&tokens, toks)?;
    } else {
        for t in toks {
            if !tokens.iter().any(|x| x == t) {
                tokens.push(t.clone());
            }
        }
    }
    let out = entries::write_entry(&target.dir, kind, &atom, &tokens)?;
    let verb = if out.created {
        "created"
    } else if out.changed {
        "updated"
    } else {
        "unchanged"
    };
    println!(
        "{verb} {}: {}",
        rel(&out.file, &target.dir),
        entries::render_line(&atom, &tokens)
    );
    Ok(0)
}

fn cmd_simple(target: &Target, kind: Kind, args: &[String]) -> Result<i32, String> {
    let atom_s = args
        .first()
        .ok_or_else(|| format!("usage: tcfg <target> {} <atom>", kind.label()))?;
    if args.len() > 1 {
        return Err(format!("usage: tcfg <target> {} <atom>", kind.label()));
    }
    let atom = Atom::parse(atom_s)?;
    if let Some(e) = entries::find_entry(&target.dir, kind, &atom) {
        println!(
            "already present in {}: {}  [{}:{}]",
            kind.dir_name(),
            e.text(),
            rel(&e.file, &target.dir),
            e.line
        );
        return Ok(0);
    }
    let out = entries::write_entry(&target.dir, kind, &atom, &[])?;
    println!("added {}: {}", rel(&out.file, &target.dir), atom);
    Ok(0)
}

fn cmd_env(target: &Target, args: &[String]) -> Result<i32, String> {
    let (atom_s, names) = args
        .split_first()
        .ok_or("usage: tcfg <target> env <atom> <envfile…>")?;
    if names.is_empty() {
        return Err("usage: tcfg <target> env <atom> <envfile…>".into());
    }
    let atom = Atom::parse(atom_s)?;
    for n in names {
        if n.contains('/') || n == "." || n == ".." {
            return Err(format!("env file must be a plain name in env/: {n}"));
        }
        if !target.dir.join("env").join(n).is_file() {
            eprintln!(
                "tcfg: warning: {} does not exist yet (expected in env/)",
                n
            );
        }
    }
    let mut tokens = entries::find_entry(&target.dir, Kind::Env, &atom)
        .map(|e| e.tokens)
        .unwrap_or_default();
    for n in names {
        if !tokens.iter().any(|x| x == n) {
            tokens.push(n.clone());
        }
    }
    let out = entries::write_entry(&target.dir, Kind::Env, &atom, &tokens)?;
    let verb = if out.created {
        "created"
    } else if out.changed {
        "updated"
    } else {
        "unchanged"
    };
    println!(
        "{verb} {}: {}",
        rel(&out.file, &target.dir),
        entries::render_line(&atom, &tokens)
    );
    Ok(0)
}

fn cmd_drop(target: &Target, args: &[String]) -> Result<i32, String> {
    let (kind_s, atom_s) = match args {
        [k, a] => (k.as_str(), a.as_str()),
        _ => return Err("usage: tcfg <target> drop <kind> <atom>".into()),
    };
    let kind = Kind::from_name(kind_s).ok_or_else(|| format!("unknown kind: {kind_s}"))?;
    let atom = Atom::parse(atom_s)?;
    let removed = entries::remove_entry(&target.dir, kind, &atom)?;
    if removed.is_empty() {
        println!("no entry for {atom} in {}", kind.dir_name());
    }
    for r in removed {
        println!("removed from {}: {}", rel(&r.file, &target.dir), r.text);
    }
    Ok(0)
}

fn cmd_why(target: &Target, args: &[String]) -> Result<i32, String> {
    let pkg = args
        .first()
        .ok_or("usage: tcfg <target> why <package> [flag]")?;
    if args.len() > 2 {
        return Err("usage: tcfg <target> why <package> [flag]".into());
    }
    let flag = args.get(1);
    let (cat, pkgname, ver) = candidate(pkg)?;

    let (entries, warns) = entries::read_all(&target.dir);
    print_warnings(&warns);
    let mut m: Vec<&Entry> = entries
        .iter()
        .filter(|e| e.atom.matches(&cat, &pkgname, ver.as_deref()))
        .collect();
    entries::sort_by_specificity(&mut m);

    println!(
        "{}: {} entries match {} ({}), least → most specific:",
        target.name,
        m.len(),
        pkg,
        match &ver {
            Some(v) => format!("{cat}/{pkgname}-{v}"),
            None => format!("{cat}/{pkgname}"),
        }
    );
    for (i, e) in m.iter().enumerate() {
        println!(
            "{:>2}  {:<20} {}  [{}:{}]",
            i + 1,
            e.kind.dir_name(),
            e.text(),
            rel(&e.file, &target.dir),
            e.line
        );
    }

    let use_entries: Vec<&Entry> = m
        .iter()
        .copied()
        .filter(|e| e.kind == Kind::Use)
        .collect();
    let (flags, groups) = entries::stack_use(&use_entries);

    let vars = makeconf::read_vars(&target.make_conf);
    let global_kw: Vec<String> = makeconf::get(&vars, "ACCEPT_KEYWORDS")
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_string)
        .collect();
    let kw_entries: Vec<&Entry> = m
        .iter()
        .copied()
        .filter(|e| e.kind == Kind::AcceptKeywords)
        .collect();
    let kw_state = entries::stack_keywords(&global_kw, &kw_entries);

    if let Some(f) = flag {
        if f.starts_with('+') {
            return Err(format!(
                "invalid flag {f:?}: package.use enables with a bare flag name, drop the '+'"
            ));
        }
        if looks_like_keyword_query(f) {
            let want = f.strip_prefix('-').unwrap_or(f);
            if let Some(k) = kw_state.iter().find(|k| k.token == want) {
                match k.entry {
                    Some(e) => println!(
                        "keyword {want}: accepted (set by {} [{}:{}])",
                        e.atom,
                        rel(&e.file, &target.dir),
                        e.line
                    ),
                    None => println!("keyword {want}: accepted (global ACCEPT_KEYWORDS)"),
                }
                if want == "**" {
                    println!(
                        "  ** accepts any keyword, including ebuilds with empty KEYWORDS (live -9999, keywordless packages)"
                    );
                }
            } else if f.starts_with('-') {
                println!(
                    "keyword {want}: not accepted here (nothing to remove; a -token in package.accept_keywords still blocks a less specific entry or the global setting)"
                );
            } else {
                println!("keyword {want}: not accepted by this layer");
            }
            return Ok(0);
        }
        let name = f.strip_prefix('-').unwrap_or(f);
        if let Some(fs) = flags.get(name) {
            println!(
                "flag {name}: {}",
                if fs.enabled { "enabled" } else { "disabled" }
            );
            println!(
                "  last set by token '{}' at {}:{}",
                fs.token,
                rel(&fs.entry.file, &target.dir),
                fs.entry.line
            );
        } else if let Some(vals) = groups.get(name.trim_end_matches(':')) {
            println!("{name}: {}", vals.join(" "));
        } else {
            println!("flag {name}: not set by any entry in this layer");
        }
        return Ok(0);
    }

    let mut enabled: Vec<&str> = Vec::new();
    let mut disabled: Vec<&str> = Vec::new();
    for (k, fs) in &flags {
        if fs.enabled {
            enabled.push(k.as_str());
        } else {
            disabled.push(k.as_str());
        }
    }
    println!("USE enabled:  {}", join_or_dash(&enabled));
    println!("USE disabled: {}", join_or_dash(&disabled));
    for (g, vals) in &groups {
        println!("{g}: {}", vals.join(" "));
    }
    let kw_toks: Vec<&str> = kw_state.iter().map(|k| k.token.as_str()).collect();
    let global_s = if global_kw.is_empty() {
        "(none)".to_string()
    } else {
        global_kw.join(" ")
    };
    println!(
        "ACCEPT_KEYWORDS: {}  (+ package.accept_keywords) → {}",
        global_s,
        join_or_dash(&kw_toks)
    );
    if kw_state.iter().any(|k| k.token == "**") {
        println!("  ** accepted: keywordless ebuilds (empty KEYWORDS, live -9999) are allowed");
    }
    Ok(0)
}

fn looks_like_keyword_query(f: &str) -> bool {
    matches!(f, "**" | "*" | "~*" | "-*" | "-**" | "-~*")
        || f.starts_with('~')
        || f.starts_with("-~")
}

fn join_or_dash(v: &[&str]) -> String {
    if v.is_empty() {
        "-".to_string()
    } else {
        v.join(" ")
    }
}

fn cmd_repo(target: &Target) -> Result<i32, String> {
    match target.local_repo() {
        Some(repo) => {
            println!("{}", repo.display());
            Ok(0)
        }
        None => Err("HOST has no stack overlay; it keeps its own /etc/portage".into()),
    }
}
