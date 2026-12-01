//! Discover literal Host aliases in the user's OpenSSH configuration.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub(crate) fn discover_hosts(config_path: Option<&Path>) -> Vec<String> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let ssh_dir = home.map(|home| Path::new(&home).join(".ssh"));
    match config_path {
        Some(path) => hosts_in(path, ssh_dir.as_deref().or_else(|| path.parent()).unwrap_or(Path::new("."))),
        None => ssh_dir.map_or_else(Vec::new, |dir| hosts_in(&dir.join("config"), &dir)),
    }
}

pub(crate) fn is_host_alias(alias: &str) -> bool {
    !alias.is_empty()
        && !alias.starts_with(['!', '-'])
        && !alias.contains(['*', '?', '[', ']', '@', '/', '\\', '"', '\''])
        && !alias.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn hosts_in(config_path: &Path, ssh_dir: &Path) -> Vec<String> {
    let mut hosts = Vec::new();
    let mut seen = HashSet::new();
    read_config(config_path, ssh_dir, &mut seen, &mut hosts, 0);
    hosts
}

fn read_config(
    path: &Path,
    ssh_dir: &Path,
    seen: &mut HashSet<PathBuf>,
    hosts: &mut Vec<String>,
    depth: usize,
) {
    if depth >= 16 || !path.is_file() {
        return;
    }
    let Ok(canonical) = path.canonicalize() else { return };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(contents) = std::fs::read(path) else { return };
    let contents = String::from_utf8_lossy(&contents);
    for line in contents.trim_start_matches('\u{feff}').lines().map(str::trim_start) {
        let keyword_end = line.find(|c: char| c == '=' || c.is_whitespace()).unwrap_or(line.len());
        let (keyword, rest) = line.split_at(keyword_end);
        let rest = rest.trim_start().strip_prefix('=').unwrap_or(rest);
        if keyword.eq_ignore_ascii_case("host") {
            for alias in words(rest) {
                if is_host_alias(&alias) && !hosts.iter().any(|host| host.eq_ignore_ascii_case(&alias)) {
                    hosts.push(alias);
                }
            }
        } else if keyword.eq_ignore_ascii_case("include") {
            for pattern in words(rest) {
                let (base, pattern) = if let Some(rest) = pattern.strip_prefix("~/").or_else(|| pattern.strip_prefix("~\\")) {
                    (ssh_dir.parent(), rest)
                } else if Path::new(&pattern).is_absolute() {
                    (None, pattern.as_str())
                } else {
                    (Some(ssh_dir), pattern.as_str())
                };
                if !pattern.contains(['*', '?', '[']) {
                    let path = base.map_or_else(|| PathBuf::from(pattern), |dir| dir.join(pattern));
                    read_config(&path, ssh_dir, seen, hosts, depth + 1);
                    continue;
                }
                let pattern = if cfg!(windows) { pattern.replace('\\', "/") } else { pattern.to_owned() };
                let pattern = base.map_or(pattern.clone(), |dir| {
                    format!("{}/{}", glob::Pattern::escape(&dir.to_string_lossy()), pattern)
                });
                if let Ok(paths) = glob::glob(&pattern) {
                    for path in paths.flatten() {
                        read_config(&path, ssh_dir, seen, hosts, depth + 1);
                    }
                }
            }
        }
    }
}

fn words(line: &str) -> Vec<String> {
    let mut chars = line.chars().peekable();
    let mut result = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    while let Some(ch) = chars.next() {
        match ch {
            '#' if quote.is_none() => break,
            '\\' if chars.peek().is_some_and(|next| {
                Some(*next) == quote || (quote.is_none() && next.is_whitespace())
            }) => word.push(chars.next().unwrap()),
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            ch if Some(ch) == quote => quote = None,
            ch if quote.is_none() && ch.is_whitespace() => {
                if !word.is_empty() {
                    result.push(std::mem::take(&mut word));
                }
            }
            ch => word.push(ch),
        }
    }
    if !word.is_empty() && quote.is_none() {
        result.push(word);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_concrete_aliases_and_reads_included_files_once() {
        let dir = std::env::temp_dir().join(format!("atlas-ssh-config-{}", std::process::id()));
        let configs = dir.join("with spaces");
        std::fs::create_dir_all(&configs).unwrap();
        let config = dir.join("custom config");
        let included = configs.join("hosts.conf");
        std::fs::write(&config, "Host Work \"work-dev\" *.example !skip # ignored\nHostName example\nInclude \"with spaces/*.conf\"\nhOSt = final work\n").unwrap();
        std::fs::write(&included, "Include \"custom config\"\nHost internal -o bad?pattern\nMatch exec \"not evaluated\"\n").unwrap();

        assert_eq!(hosts_in(&config, &dir), ["Work", "work-dev", "internal", "final"]);

        std::fs::remove_file(included).unwrap();
        std::fs::remove_file(config).unwrap();
        std::fs::remove_dir(configs).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
