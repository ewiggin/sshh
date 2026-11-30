//! The machines of your tailnet, from `tailscale status --json`.
//!
//! Each peer becomes a connection named after its machine name (the first
//! label of its MagicDNS name) that connects to that MagicDNS name, or to its
//! Tailscale IP without MagicDNS. Its ACL tags (`tag:prod`) become tags.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{Ignored, Parsed, entries, read_input, tool_output};
use crate::model::HostData;

/// The CLI; on macOS the App Store app doesn't put it in PATH.
const PROGRAMS: &[&str] = if cfg!(target_os = "macos") {
    &[
        "tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ]
} else {
    &["tailscale"]
};

/// Runs `tailscale status --json`, or reads its saved output from `file`
/// (`-` = standard input).
pub fn load(file: Option<&Path>) -> Result<Parsed> {
    let json = match file {
        Some(path) => read_input(path)?,
        None => tool_output(PROGRAMS, &["status", "--json"])?,
    };
    parse(&json)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Status {
    /// `null` when the tailnet has no other machine.
    peer: Option<HashMap<String, Peer>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Peer {
    #[serde(default)]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "TailscaleIPs")]
    tailscale_ips: Option<Vec<String>>,
    tags: Option<Vec<String>>,
    /// Only on Mullvad exit nodes.
    location: Option<serde_json::Value>,
}

pub fn parse(json: &str) -> Result<Parsed> {
    let status: Status =
        serde_json::from_str(json).context("invalid `tailscale status --json` output")?;
    let mut parsed = Parsed::default();
    let mut mullvad = 0;
    for peer in status.peer.unwrap_or_default().into_values() {
        if peer.location.is_some() {
            mullvad += 1;
            continue;
        }
        match host(&peer) {
            Some(host) => parsed.hosts.push(host),
            None => parsed.ignored.push(Ignored {
                entry: peer.host_name.clone(),
                reason: "no name or address",
            }),
        }
    }
    // The peers come from a map: sort them for a stable report.
    parsed.hosts.sort_by(|a, b| a.alias.cmp(&b.alias));
    if mullvad > 0 {
        parsed.ignored.push(Ignored {
            entry: entries(mullvad),
            reason: "Mullvad exit nodes",
        });
    }
    Ok(parsed)
}

fn host(peer: &Peer) -> Option<HostData> {
    let dns_name = peer.dns_name.trim_end_matches('.');
    let (alias, hostname) = match dns_name.split_once('.') {
        Some((machine, _)) => (machine.to_lowercase(), dns_name.to_string()),
        // Without MagicDNS: the IP, preferably IPv4.
        None => {
            let ips = peer.tailscale_ips.as_deref().unwrap_or_default();
            let ip = ips.iter().find(|ip| !ip.contains(':')).or(ips.first())?;
            (machine_name(&peer.host_name), ip.clone())
        }
    };
    if alias.is_empty() {
        return None;
    }
    let tags = peer.tags.iter().flatten();
    Some(HostData {
        alias,
        hostname,
        tags: tags
            .map(|t| t.strip_prefix("tag:").unwrap_or(t).to_string())
            .collect(),
        ..HostData::default()
    })
}

/// Tailscale's machine name for an OS host name: lowercase, with `-` for
/// anything but letters and digits (`Ana's MacBook` → `ana-s-macbook`).
fn machine_name(host_name: &str) -> String {
    let name: String = host_name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    name.trim_matches('-').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = r#"{
        "Self": {"HostName": "laptop", "DNSName": "laptop.tail1234.ts.net."},
        "Peer": {
            "nodekey:1": {
                "HostName": "web-server",
                "DNSName": "web.tail1234.ts.net.",
                "TailscaleIPs": ["100.64.0.2", "fd7a:115c:a1e0::2"],
                "Tags": ["tag:prod", "tag:web"]
            },
            "nodekey:2": {
                "HostName": "Ana's MacBook",
                "DNSName": "",
                "TailscaleIPs": ["fd7a:115c:a1e0::3", "100.64.0.3"]
            },
            "nodekey:3": {
                "HostName": "us-nyc-wg-301.mullvad.ts.net",
                "DNSName": "us-nyc-wg-301.mullvad.ts.net.",
                "Location": {"Country": "USA"}
            },
            "nodekey:4": {"HostName": "", "DNSName": ""}
        }
    }"#;

    #[test]
    fn peers_become_connections() {
        let parsed = parse(STATUS).unwrap();
        let hosts: Vec<_> = parsed
            .hosts
            .iter()
            .map(|h| (h.alias.as_str(), h.hostname.as_str(), h.tags.clone()))
            .collect();
        assert_eq!(
            hosts,
            [
                ("ana-s-macbook", "100.64.0.3", vec![]),
                (
                    "web",
                    "web.tail1234.ts.net",
                    vec!["prod".to_string(), "web".to_string()]
                ),
            ]
        );
        let ignored: Vec<_> = parsed
            .ignored
            .iter()
            .map(|i| (i.entry.as_str(), i.reason))
            .collect();
        assert_eq!(
            ignored,
            [
                ("", "no name or address"),
                ("1 entry", "Mullvad exit nodes")
            ]
        );
    }

    #[test]
    fn no_peers_or_broken_output() {
        assert!(parse(r#"{"Peer": null}"#).unwrap().hosts.is_empty());
        assert!(parse("{}").unwrap().hosts.is_empty());
        let e = parse("not json").unwrap_err();
        assert!(format!("{e:#}").contains("tailscale status"));
    }
}
