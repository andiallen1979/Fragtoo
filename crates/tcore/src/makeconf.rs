// SPDX-License-Identifier: GPL-2.0-or-later
//! Minimal make.conf reader: `VAR="value"` lines with `${VAR}` / `$VAR`
//! expansion in file order (the way Portage's own getconfig resolves them).

use std::collections::HashMap;
use std::fs;
use std::path::Path;

fn expand(input: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && i + 1 < chars.len() && chars[i + 1] == '$' {
            // escaped dollar stays literal
            out.push('$');
            i += 2;
            continue;
        }
        if c == '$' {
            if i + 1 < chars.len() && chars[i + 1] == '{' {
                if let Some(close) = (i + 2..chars.len()).find(|&j| chars[j] == '}') {
                    let name: String = chars[i + 2..close].iter().collect();
                    out.push_str(&lookup(vars, &name));
                    i = close + 1;
                    continue;
                }
            } else {
                let mut j = i + 1;
                while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                    j += 1;
                }
                if j > i + 1 {
                    let name: String = chars[i + 1..j].iter().collect();
                    out.push_str(&lookup(vars, &name));
                    i = j;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

fn lookup(vars: &HashMap<String, String>, name: &str) -> String {
    if let Some(v) = vars.get(name) {
        return v.clone();
    }
    std::env::var(name).unwrap_or_default()
}

/// Parse make.conf text into ordered (key, expanded value) pairs.
/// Later assignments to the same key replace earlier ones in place.
pub fn parse_vars(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut map: HashMap<String, String> = HashMap::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim_start).unwrap_or(line);
        let Some((k, v)) = line.split_once('=') else { continue };
        let k = k.trim();
        if k.is_empty()
            || k.as_bytes()[0].is_ascii_digit()
            || !k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let mut v = v.trim().to_string();
        if v.len() >= 2
            && ((v.starts_with('"') && v.ends_with('"')) || (v.starts_with('\'') && v.ends_with('\'')))
        {
            v = v[1..v.len() - 1].to_string();
        }
        let expanded = expand(&v, &map);
        map.insert(k.to_string(), expanded.clone());
        if let Some(e) = out.iter_mut().find(|(ek, _)| ek == k) {
            e.1 = expanded;
        } else {
            out.push((k.to_string(), expanded));
        }
    }
    out
}

/// Read a make.conf file; missing file → empty list.
pub fn read_vars(path: &Path) -> Vec<(String, String)> {
    match fs::read_to_string(path) {
        Ok(t) => parse_vars(&t),
        Err(_) => Vec::new(),
    }
}

pub fn get<'a>(vars: &'a [(String, String)], key: &str) -> Option<&'a str> {
    vars.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// The make.conf written by `tcfg new` for a fresh target layer.
pub fn default_make_conf(target: &str, ver: &str) -> String {
    format!(
        "TARGET=\"{target}\"\nVER=\"{ver}\"\nPKGDIR=\"/var/cache/binpkgs/${{TARGET}}/${{VER}}\"\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_in_order_and_unescapes() {
        let text = r#"
COMMON_NAME="Ronan"
VVV="1.1.13"
PKGDIR="/var/cache/binpkgs/${COMMON_NAME}/${VVV}"
COMMON_FLAGS="-march=znver5 -O2 -pipe"
CFLAGS="${COMMON_FLAGS}"
PORTAGE_IONICE_COMMAND="ionice -c 3 -p \${PID}"
"#;
        let vars = parse_vars(text);
        assert_eq!(get(&vars, "PKGDIR"), Some("/var/cache/binpkgs/Ronan/1.1.13"));
        assert_eq!(get(&vars, "CFLAGS"), Some("-march=znver5 -O2 -pipe"));
        assert_eq!(get(&vars, "PORTAGE_IONICE_COMMAND"), Some("ionice -c 3 -p ${PID}"));
    }

    #[test]
    fn default_make_conf_uses_target_and_ver() {
        let t = default_make_conf("kevin", "0.0.1");
        let vars = parse_vars(&t);
        assert_eq!(get(&vars, "TARGET"), Some("kevin"));
        assert_eq!(get(&vars, "VER"), Some("0.0.1"));
        assert_eq!(get(&vars, "PKGDIR"), Some("/var/cache/binpkgs/kevin/0.0.1"));
    }
}
