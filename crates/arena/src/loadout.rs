// SPDX-License-Identifier: GPL-2.0-or-later
//! arena::loadout — curates one target's Portage config layer (make.conf, package.*,
//! kernel/config.d, the local overlay) or the live HOST config.

use std::path::{Path, PathBuf};
use tcore::atom::{split_cpv, Atom};
use tcore::entries::{self, Entry, Kind};
use tcore::makeconf;
use tcore::stack::{self, Stack, Target};
use tcore::tree;

pub fn run_cli(
    args: &[String],
    root_override: Option<PathBuf>,
    app_name: &str,
    version: &str,
) -> Result<i32, String> {
    let mut root: Option<PathBuf> = root_override;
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
        print_help(app_name);
        return Ok(0);
    };
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print_help(app_name);
            Ok(0)
        }
        "--version" | "version" => {
            println!("{app_name} {version}");
            Ok(0)
        }
        "list" => cmd_list(&stack),
        "new" => cmd_new(&stack, &rest[1..]),
        "show" => {
            let name = rest.get(1).map(String::as_str).unwrap_or("HOST");
            if rest.len() > 3 {
                return Err("usage: show [target] [package]".into());
            }
            let target = stack.resolve(name)?;
            let package_args = rest.get(2..).unwrap_or(&[]);
            cmd_show(&target, package_args)
        }
        "render" => {
            let name = rest.get(1).ok_or("usage: render <target>")?;
            if rest.len() != 2 {
                return Err("usage: render <target>".into());
            }
            let target = stack.resolve(name)?;
            cmd_render(&target)
        }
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
                Some("var") => cmd_var(&target, &rest[2..]),
                Some("render") => {
                    if rest.len() != 2 {
                        return Err("usage: <target> render".into());
                    }
                    cmd_render(&target)
                }
                Some("drop") => cmd_drop(&target, &rest[2..]),
                Some("why") => cmd_why(&target, &rest[2..]),
                Some("repo") => cmd_repo(&target),
                Some(other) => Err(format!("unknown verb '{other}' (try: {app_name} help)")),
            }
        }
    }
}

fn print_help(app_name: &str) {
    println!(
        "\
{app_name} — curate a build target's Portage config layer

usage:
  {app_name} [--root DIR] list
  {app_name} [--root DIR] new <target> [--ver V]
  {app_name} [--root DIR] <target> [show]               overview of the layer
  {app_name} [--root DIR] <target> show <package>       entries matching a package
  {app_name} [--root DIR] <target> use <atom> <flags…>  flag -flag -*
  {app_name} [--root DIR] <target> kw <atom> <keywords…>   amd64 ~amd64 * ~* ** -token
  {app_name} [--root DIR] <target> mask <atom>
  {app_name} [--root DIR] <target> unmask <atom>
  {app_name} [--root DIR] <target> license <atom> <licenses…>
  {app_name} [--root DIR] <target> env <atom> <envfile…>
  {app_name} [--root DIR] <target> var NAME=VALUE
  {app_name} [--root DIR] show [target]        show a target (defaults to HOST)
  {app_name} [--root DIR] render <target>      canonical JSON + BLAKE3 design hash
  {app_name} [--root DIR] <target> drop <kind> <atom>
  {app_name} [--root DIR] <target> why <package> [flag]
  {app_name} [--root DIR] <target> repo                  path of the kept local overlay

<target> is a target in the stack, or HOST for the live /etc/portage.
A bare cat/pkg-1.2.3 is written as the minimal exact atom =cat/pkg-1.2.3;
>=  <=  ~  =*  are used only when written that way.

stack root: --root DIR, TCFG_ROOT, or {DEFAULT_ROOT}. HOST paths come from
TCFG_HOST_PORTAGE / TCFG_HOST_KERNEL (defaults /etc/portage, /etc/kernel/config.d).",
        app_name = app_name,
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
        eprintln!("warning: {w}");
    }
}

fn cmd_list(stack: &Stack) -> Result<i32, String> {
    let list = stack.list();
    if list.is_empty() {
        println!(
            "no targets in {}  (create one with: new <target>)",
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
    let name = name.ok_or("usage: new <target> [--ver V]")?;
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
        return Err("usage: <target> show [package]".into());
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
        .ok_or("usage: <target> use <atom> <flags…>")?;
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
        .ok_or_else(|| format!("usage: <target> {} <atom> <values…>", kind.label()))?;
    if toks.is_empty() {
        return Err(format!("usage: <target> {} <atom> <values…>", kind.label()));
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
        .ok_or_else(|| format!("usage: <target> {} <atom>", kind.label()))?;
    if args.len() > 1 {
        return Err(format!("usage: <target> {} <atom>", kind.label()));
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
        .ok_or("usage: <target> env <atom> <envfile…>")?;
    if names.is_empty() {
        return Err("usage: <target> env <atom> <envfile…>".into());
    }
    let atom = Atom::parse(atom_s)?;
    for n in names {
        if n.contains('/') || n == "." || n == ".." {
            return Err(format!("env file must be a plain name in env/: {n}"));
        }
        if !target.dir.join("env").join(n).is_file() {
            eprintln!(
                "warning: {} does not exist yet (expected in env/)",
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
        _ => return Err("usage: <target> drop <kind> <atom>".into()),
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
        .ok_or("usage: <target> why <package> [flag]")?;
    if args.len() > 2 {
        return Err("usage: <target> why <package> [flag]".into());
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


/// Change one assignment in make.conf, retaining comments and every unrelated
/// line. The resulting file is committed by fsync + atomic rename.
fn cmd_var(target: &Target, args: &[String]) -> Result<i32, String> {
    let assignment = args.first().ok_or("usage: var NAME=VALUE")?;
    if args.len() != 1 {
        return Err("usage: var NAME=VALUE".into());
    }
    let (name, value) = assignment
        .split_once('=')
        .ok_or("usage: var NAME=VALUE")?;
    if name.is_empty()
        || !(name.as_bytes()[0].is_ascii_alphabetic() || name.as_bytes()[0] == b'_')
        || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!("invalid make.conf variable name: {name:?}"));
    }
    if value.chars().any(|c| matches!(c, '\n' | '\r' | '\0' | '"')) {
        return Err("make.conf values must be one line and cannot contain a double quote".into());
    }

    let old = match std::fs::read_to_string(&target.make_conf) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => {
            return Err(format!("{}: {error}", target.make_conf.display()));
        }
    };
    let mut lines: Vec<String> = old.lines().map(str::to_string).collect();
    let mut matches = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') {
            continue;
        }
        let assignment_line = trimmed
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(trimmed);
        if let Some((key, _)) = assignment_line.split_once('=') {
            if key.trim() == name {
                matches.push(index);
            }
        }
    }

    let rendered_line = format!("{name}=\"{value}\"");
    let created = matches.is_empty();
    if let Some(last) = matches.last().copied() {
        lines[last] = rendered_line;
        for index in matches[..matches.len() - 1].iter().rev() {
            lines.remove(*index);
        }
    } else {
        lines.push(rendered_line);
    }
    let mut rendered = lines.join("\n");
    if !rendered.is_empty() || old.ends_with('\n') || created {
        rendered.push('\n');
    }
    atomic_write(&target.make_conf, rendered.as_bytes())?;

    let parsed = makeconf::read_vars(&target.make_conf);
    let effective = makeconf::get(&parsed, name).unwrap_or("");
    println!(
        "{} {}={}",
        if created { "set" } else { "updated" },
        name,
        effective
    );
    Ok(0)
}

fn cmd_render(target: &Target) -> Result<i32, String> {
    let rendered = render_target(target)?;
    eprintln!("blake3: {}", rendered.blake3);
    use std::io::Write as _;
    std::io::stdout()
        .write_all(&rendered.bytes)
        .map_err(|e| format!("write loadout JSON: {e}"))?;
    Ok(0)
}

/// The byte-exact canonical design emitted by loadout render.
#[derive(Debug, Clone)]
pub struct RenderedLoadout {
    pub bytes: Vec<u8>,
    pub blake3: String,
}

/// Render all loadout inputs into deterministic, compact JSON and hash those
/// exact bytes. Paths and JSON keys are ordered, independent of filesystem
/// enumeration order or the machine's absolute stack root.
pub fn render_target(target: &Target) -> Result<RenderedLoadout, String> {
    use std::collections::BTreeMap;

    let mut files = BTreeMap::<String, String>::new();
    add_render_tree(&target.dir, &target.dir, "", &mut files)?;

    // HOST's kernel fragments are outside /etc/portage, unlike stack targets.
    if target.is_host {
        add_render_tree(
            &target.kernel_dir,
            &target.kernel_dir,
            "kernel/config.d",
            &mut files,
        )?;
    }

    let vars = makeconf::read_vars(&target.make_conf);
    let design_target = makeconf::get(&vars, "TARGET").unwrap_or(&target.name);
    let design_ver = makeconf::get(&vars, "VER");

    let mut document = BTreeMap::<String, serde_json::Value>::new();
    document.insert("files".into(), serde_json::json!(files));
    document.insert("schema".into(), serde_json::json!(1));
    document.insert("target".into(), serde_json::json!(design_target));
    document.insert("ver".into(), serde_json::json!(design_ver));

    let bytes = serde_json::to_vec(&document)
        .map_err(|e| format!("encode loadout JSON: {e}"))?;
    let blake3 = blake3::hash(&bytes).to_hex().to_string();
    Ok(RenderedLoadout { bytes, blake3 })
}

fn add_render_tree(
    root: &Path,
    directory: &Path,
    prefix: &str,
    files: &mut std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    for path in tree::recursive_files(directory) {
        let relative = path
            .strip_prefix(root)
            .map_err(|_| format!(
                "{} is outside loadout root {}",
                path.display(),
                root.display()
            ))?;
        let relative = relative.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
        let relative = if prefix.is_empty() {
            relative
        } else {
            format!("{}/{}", prefix.trim_end_matches('/'), relative)
        };

        // Portage regenerates these repository caches; they are not design input.
        if relative.starts_with("repo/metadata/md5-cache/")
            || relative.starts_with("repo/metadata/cache/")
            || relative == "repo/metadata/timestamp.chk"
        {
            continue;
        }

        let contents = std::fs::read(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let contents = String::from_utf8(contents)
            .map_err(|_| format!("{} is not UTF-8 text and cannot be rendered", path.display()))?;
        files.insert(relative, contents);
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;

    let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("make.conf");
    let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let temporary = parent.join(format!(
        ".{file_name}.tmp-{}-{serial}",
        std::process::id()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|e| format!("{}: {e}", temporary.display()))?;

    let result = (|| {
        file.write_all(bytes)
            .map_err(|e| format!("{}: {e}", temporary.display()))?;
        file.sync_all()
            .map_err(|e| format!("{}: {e}", temporary.display()))?;
        fs::rename(&temporary, path).map_err(|e| format!("{}: {e}", path.display()))?;
        let directory = fs::File::open(parent)
            .map_err(|e| format!("{}: {e}", parent.display()))?;
        directory
            .sync_all()
            .map_err(|e| format!("{}: {e}", parent.display()))?;
        Ok::<(), String>(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod loadout_tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temporary_root(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "arena-loadout-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn render_is_deterministic_and_hashes_the_exact_bytes() {
        let root = temporary_root("render");
        let stack = Stack::new(Some(root.clone()));
        let target = stack.create("kevin", "0.0.1").unwrap();
        fs::create_dir_all(target.dir.join("package.use/app-misc")).unwrap();
        fs::write(
            target.dir.join("package.use/app-misc/app"),
            "=app-misc/app-1.0 cuda\n",
        )
        .unwrap();
        fs::write(
            target.dir.join("kernel/config.d/90-local.config"),
            "CONFIG_X=y\n",
        )
        .unwrap();
        fs::create_dir_all(target.dir.join("patches/app-misc/app")).unwrap();
        fs::write(
            target.dir.join("patches/app-misc/app/010-fix.patch"),
            "diff --git a/a b/a\n",
        )
        .unwrap();

        let first = render_target(&target).unwrap();
        let second = render_target(&target).unwrap();
        assert_eq!(first.bytes, second.bytes);
        assert_eq!(
            first.blake3,
            blake3::hash(&first.bytes).to_hex().to_string()
        );
        let json: serde_json::Value = serde_json::from_slice(&first.bytes).unwrap();
        assert_eq!(json["schema"], 1);
        assert_eq!(json["target"], "kevin");
        assert_eq!(json["ver"], "0.0.1");
        assert!(json["files"]["make.conf"].as_str().unwrap().contains("TARGET"));
        assert!(json["files"]["package.use/app-misc/app"]
            .as_str()
            .unwrap()
            .contains("cuda"));
        assert!(json["files"]["patches/app-misc/app/010-fix.patch"].is_string());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn render_includes_host_kernel_fragments() {
        let root = temporary_root("host");
        let portage = root.join("etc/portage");
        let kernel = root.join("etc/kernel/config.d");
        fs::create_dir_all(&portage).unwrap();
        fs::create_dir_all(&kernel).unwrap();
        fs::write(portage.join("make.conf"), "TARGET=\"HOST\"\nVER=\"1\"\n").unwrap();
        fs::write(kernel.join("90-local.config"), "CONFIG_TEST=y\n").unwrap();

        let target = Target {
            name: "HOST".into(),
            is_host: true,
            dir: portage,
            kernel_dir: kernel,
            make_conf: root.join("etc/portage/make.conf"),
        };
        let rendered = render_target(&target).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&rendered.bytes).unwrap();
        assert_eq!(
            json["files"]["kernel/config.d/90-local.config"],
            "CONFIG_TEST=y\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn var_updates_one_assignment_and_preserves_comments() {
        let root = temporary_root("var");
        let stack = Stack::new(Some(root.clone()));
        let target = stack.create("kevin", "0.0.1").unwrap();
        fs::write(
            &target.make_conf,
            "# keep me\nCFLAGS=\"-O2\"\n# duplicate\nCFLAGS=\"-O0\"\n",
        )
        .unwrap();

        cmd_var(&target, &["CFLAGS=-O3 -pipe".into()]).unwrap();
        let content = fs::read_to_string(&target.make_conf).unwrap();
        assert!(content.contains("# keep me"));
        assert!(content.contains("# duplicate"));
        assert_eq!(
            content.lines().filter(|line| line.starts_with("CFLAGS=")).count(),
            1
        );
        assert!(content.contains("CFLAGS=\"-O3 -pipe\""));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn var_refuses_invalid_names_and_multiline_values() {
        let root = temporary_root("var-invalid");
        let stack = Stack::new(Some(root.clone()));
        let target = stack.create("kevin", "0.0.1").unwrap();
        assert!(cmd_var(&target, &["1CFLAGS=x".into()]).is_err());
        assert!(cmd_var(&target, &["CFLAGS=one\ntwo".into()]).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
