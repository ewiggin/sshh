//! Ansible inventories, through `ansible-inventory --list`: it reads every
//! inventory format (INI, YAML, scripts, plugins, `host_vars`/`group_vars`)
//! and prints JSON.
//!
//! Each host becomes a connection named as in the inventory; `ansible_host`,
//! `ansible_user` and `ansible_port` (or their old `ansible_ssh_*` names) set
//! where it connects, and its groups (with the groups that contain them) become
//! tags.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Ignored, Parsed, non_default_port, tool_output};
use crate::model::HostData;

/// Groups every host is in: not useful as tags.
const IMPLICIT_GROUPS: &[&str] = &["all", "ungrouped"];
/// `ansible_connection` values that go through ssh.
const SSH_CONNECTIONS: &[&str] = &["ssh", "smart", "paramiko", "paramiko_ssh"];

/// Runs `ansible-inventory --list`, on `inventory` (a file, directory or
/// script) or on the one Ansible is configured with.
pub fn load(inventory: Option<&Path>) -> Result<Parsed> {
    // `ansible-inventory` only warns about a missing inventory.
    if let Some(path) = inventory
        && !path.exists()
    {
        bail!("inventory '{}' not found", path.display());
    }
    let mut args = vec!["--list"];
    let inventory = inventory.map(|p| p.to_string_lossy());
    if let Some(inventory) = &inventory {
        args.extend(["-i", inventory]);
    }
    parse(&tool_output(&["ansible-inventory"], &args)?)
}

#[derive(Deserialize, Default)]
struct Group {
    #[serde(default)]
    hosts: Vec<String>,
    #[serde(default)]
    children: Vec<String>,
}

#[derive(Deserialize, Default)]
struct Meta {
    #[serde(default)]
    hostvars: BTreeMap<String, Map<String, Value>>,
}

pub fn parse(json: &str) -> Result<Parsed> {
    let mut groups: BTreeMap<String, Value> =
        serde_json::from_str(json).context("invalid `ansible-inventory --list` output")?;
    let meta: Meta = match groups.remove("_meta") {
        Some(meta) => serde_json::from_value(meta).context("invalid '_meta' in the inventory")?,
        None => Meta::default(),
    };
    let groups: BTreeMap<String, Group> = groups
        .into_iter()
        .map(|(name, group)| {
            let group = serde_json::from_value(group)
                .with_context(|| format!("invalid group '{name}' in the inventory"))?;
            Ok((name, group))
        })
        .collect::<Result<_>>()?;
    // Every host is in some group (`ungrouped` at least); hosts without
    // variables are missing from `hostvars`.
    let names: BTreeSet<&String> = groups.values().flat_map(|g| &g.hosts).collect();
    let no_vars = Map::new();
    let mut parsed = Parsed::default();
    for name in names {
        let vars = meta.hostvars.get(name).unwrap_or(&no_vars);
        match host(name, vars) {
            Ok(mut host) => {
                host.tags = tags(name, &groups);
                parsed.hosts.push(host);
            }
            Err(reason) => parsed.ignored.push(Ignored {
                entry: name.clone(),
                reason,
            }),
        }
    }
    Ok(parsed)
}

/// The connection for host `name`, or why it isn't one.
fn host(name: &str, vars: &Map<String, Value>) -> Result<HostData, &'static str> {
    let var = |names: &[&str]| names.iter().find_map(|n| vars.get(*n)).map(text);
    if let Some(connection) = var(&["ansible_connection"])
        && !SSH_CONNECTIONS.contains(&connection.as_str())
    {
        return Err("ansible_connection is not ssh");
    }
    let hostname = var(&["ansible_host", "ansible_ssh_host"]).unwrap_or_else(|| name.into());
    let user = var(&["ansible_user", "ansible_ssh_user"]);
    let port = var(&["ansible_port", "ansible_ssh_port"]);
    // `ansible-inventory` doesn't render templates: we can't either.
    if [Some(&hostname), user.as_ref(), port.as_ref()]
        .into_iter()
        .flatten()
        .any(|v| v.contains("{{"))
    {
        return Err("uses a Jinja template in ansible_host, ansible_user or ansible_port");
    }
    let port = match port {
        Some(port) => Some(port.parse().map_err(|_| "invalid ansible_port")?),
        None => None,
    };
    Ok(HostData {
        alias: name.into(),
        hostname,
        user,
        port: port.and_then(non_default_port),
        ..HostData::default()
    })
}

/// A variable as text: ports can be numbers or strings.
fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The groups of host `name`, and the groups that contain them, sorted.
fn tags(name: &str, groups: &BTreeMap<String, Group>) -> Vec<String> {
    let mut found = BTreeSet::new();
    let mut pending: Vec<&str> = groups
        .iter()
        .filter(|(_, g)| g.hosts.iter().any(|h| h == name))
        .map(|(group, _)| group.as_str())
        .collect();
    while let Some(group) = pending.pop() {
        if !found.insert(group) {
            continue;
        }
        let parents = groups
            .iter()
            .filter(|(_, g)| g.children.iter().any(|c| c == group));
        pending.extend(parents.map(|(parent, _)| parent.as_str()));
    }
    found
        .into_iter()
        .filter(|g| !IMPLICIT_GROUPS.contains(g))
        .map(String::from)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `ansible-inventory --list` of an INI inventory with nested groups.
    const INVENTORY: &str = r#"{
        "_meta": {
            "hostvars": {
                "db1": {"ansible_ssh_host": "10.0.0.21", "ansible_ssh_user": "postgres"},
                "localhost": {"ansible_connection": "local"},
                "tmpl": {"ansible_host": "{{ inventory_hostname }}.lan"},
                "web1": {"ansible_host": "10.0.0.11", "ansible_port": 2222, "ansible_user": "deploy"},
                "web2": {"ansible_host": "10.0.0.12", "ansible_port": "22"},
                "bad": {"ansible_port": "ssh"}
            },
            "profile": "inventory_legacy"
        },
        "all": {"children": ["ungrouped", "prod"]},
        "db": {"hosts": ["db1", "tmpl"]},
        "prod": {"children": ["web", "db"]},
        "ungrouped": {"hosts": ["plain.example.com", "localhost", "bad"]},
        "web": {"hosts": ["web1", "web2"]}
    }"#;

    #[test]
    fn hosts_with_their_groups() {
        let parsed = parse(INVENTORY).unwrap();
        let hosts: Vec<_> = parsed
            .hosts
            .iter()
            .map(|h| {
                (
                    h.alias.as_str(),
                    h.hostname.as_str(),
                    h.user.as_deref(),
                    h.port,
                    h.tags.join(","),
                )
            })
            .collect();
        assert_eq!(
            hosts,
            [
                ("db1", "10.0.0.21", Some("postgres"), None, "db,prod".into()),
                (
                    "plain.example.com",
                    "plain.example.com",
                    None,
                    None,
                    String::new()
                ),
                (
                    "web1",
                    "10.0.0.11",
                    Some("deploy"),
                    Some(2222),
                    "prod,web".into()
                ),
                ("web2", "10.0.0.12", None, None, "prod,web".into()),
            ]
        );
        let ignored: Vec<_> = parsed.ignored.iter().map(|i| i.entry.as_str()).collect();
        assert_eq!(ignored, ["bad", "localhost", "tmpl"]);
    }

    #[test]
    fn empty_or_broken_output() {
        let empty = r#"{"_meta": {"hostvars": {}}, "all": {"children": ["ungrouped"]}}"#;
        assert!(parse(empty).unwrap().hosts.is_empty());
        assert!(format!("{:#}", parse("[]").unwrap_err()).contains("ansible-inventory"));
        let e = parse(r#"{"web": {"hosts": "web1"}}"#).unwrap_err();
        assert!(format!("{e:#}").contains("'web'"), "{e:#}");
    }
}
