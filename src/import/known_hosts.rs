//! `~/.ssh/known_hosts`: one connection per host ssh has already connected to.
//!
//! Each line is `[marker] names keytype key [comment]`, `names` being a comma
//! separated list (`web.example.com,192.0.2.10`, `[web]:2222`). The first
//! name that is not an IP address becomes the connection; the rest of the
//! list are other names of the same host.

use std::collections::HashSet;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use anyhow::Result;

use super::{Ignored, Parsed, entries, non_default_port, read_input};
use crate::model::HostData;

pub fn default_path() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.home_dir().join(".ssh").join("known_hosts"))
}

pub fn parse_file(path: &Path) -> Result<Parsed> {
    Ok(parse(&read_input(path)?))
}

/// What a line of known_hosts holds.
#[derive(Debug, PartialEq, Eq)]
enum Line<'a> {
    /// A host by name, with its port when it isn't 22.
    Host(&'a str, Option<u16>),
    /// `HashKnownHosts`: the names can't be read back.
    Hashed,
    /// Only IP addresses.
    IpOnly,
    /// Not a host (a marker or a pattern); the entry to report and why.
    Other(&'a str, &'static str),
}

pub fn parse(text: &str) -> Parsed {
    let mut parsed = Parsed::default();
    let mut seen = HashSet::new();
    let (mut hashed, mut ip_only) = (0, 0);
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        match classify(line) {
            Line::Host(name, port) => {
                if seen.insert((name, port)) {
                    parsed.hosts.push(HostData {
                        alias: name.into(),
                        hostname: name.into(),
                        port,
                        ..HostData::default()
                    });
                }
            }
            Line::Hashed => hashed += 1,
            Line::IpOnly => ip_only += 1,
            Line::Other(entry, reason) => parsed.ignored.push(Ignored {
                entry: entry.into(),
                reason,
            }),
        }
    }
    if hashed > 0 {
        parsed.ignored.push(Ignored {
            entry: entries(hashed),
            reason: "hashed with HashKnownHosts: the names can't be read back",
        });
    }
    if ip_only > 0 {
        parsed.ignored.push(Ignored {
            entry: entries(ip_only),
            reason: "only an IP address, no name",
        });
    }
    parsed
}

fn classify(line: &str) -> Line<'_> {
    let names = line.split_whitespace().next().unwrap_or_default();
    if names.starts_with('@') {
        return Line::Other(line, "a @cert-authority or @revoked line, not a host");
    }
    if names.starts_with('|') {
        return Line::Hashed;
    }
    for name in names.split(',') {
        if name.contains(['*', '?', '!']) {
            return Line::Other(name, "a pattern, not a host");
        }
        let Some((host, port)) = split_port(name) else {
            return Line::Other(name, "invalid host");
        };
        if host.parse::<IpAddr>().is_err() {
            return Line::Host(host, non_default_port(port));
        }
    }
    Line::IpOnly
}

/// `[host]:port` → (host, port); a bare name has port 22.
fn split_port(name: &str) -> Option<(&str, u16)> {
    let Some(rest) = name.strip_prefix('[') else {
        return (!name.is_empty()).then_some((name, 22));
    };
    let (host, port) = rest.split_once("]:")?;
    Some((host, port.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_lines() {
        let cases = [
            (
                "web.example.com ssh-ed25519 AAAA",
                Line::Host("web.example.com", None),
            ),
            ("web,192.0.2.10 ssh-rsa AAAA", Line::Host("web", None)),
            ("192.0.2.10,web ssh-rsa AAAA", Line::Host("web", None)),
            (
                "[git.example.com]:2222 ssh-ed25519 AAAA",
                Line::Host("git.example.com", Some(2222)),
            ),
            ("[web]:22 ssh-ed25519 AAAA", Line::Host("web", None)),
            ("192.0.2.10 ssh-ed25519 AAAA", Line::IpOnly),
            (
                "[2001:db8::1]:2222,192.0.2.1 ssh-ed25519 AAAA",
                Line::IpOnly,
            ),
            ("|1|c2FsdA==|aGFzaA== ssh-ed25519 AAAA", Line::Hashed),
            (
                "*.lan ssh-ed25519 AAAA",
                Line::Other("*.lan", "a pattern, not a host"),
            ),
            (
                "[web]:port ssh-ed25519 AAAA",
                Line::Other("[web]:port", "invalid host"),
            ),
        ];
        for (line, expected) in cases {
            assert_eq!(classify(line), expected, "{line}");
        }
        assert!(matches!(
            classify("@cert-authority *.example.com ssh-rsa AAAA"),
            Line::Other(_, "a @cert-authority or @revoked line, not a host")
        ));
    }

    #[test]
    fn one_connection_per_host() {
        let text = "\
# comment

web ssh-ed25519 AAAA
web ssh-rsa BBBB
[web]:2222 ssh-ed25519 CCCC
db.lan,10.0.0.5 ecdsa-sha2-nistp256 DDDD
|1|a|b ssh-ed25519 EEEE
|1|c|d ssh-ed25519 FFFF
10.0.0.9 ssh-ed25519 GGGG
";
        let parsed = parse(text);
        let hosts: Vec<_> = parsed
            .hosts
            .iter()
            .map(|h| (h.alias.as_str(), h.hostname.as_str(), h.port))
            .collect();
        // `web` twice: the second one conflicts on import (`--on-conflict`).
        assert_eq!(
            hosts,
            [
                ("web", "web", None),
                ("web", "web", Some(2222)),
                ("db.lan", "db.lan", None)
            ]
        );
        let ignored: Vec<_> = parsed.ignored.iter().map(|i| i.entry.as_str()).collect();
        assert_eq!(ignored, ["2 entries", "1 entry"]);
    }
}
