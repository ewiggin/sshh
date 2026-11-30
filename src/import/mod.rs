//! Import sources (`sshh import --from …`): each one turns its input into
//! connections for `Db::import_hosts`, plus what it left out and why.

use std::io::{ErrorKind, Read};
use std::path::Path;
use std::process::{Command, Stdio};
use std::{fs, io};

use anyhow::{Context, Result, bail};

use crate::model::HostData;

pub mod ansible;
pub mod known_hosts;
pub mod tailscale;

/// Where `sshh import` reads connections from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Source {
    /// sshh's own JSON (`sshh export`)
    #[default]
    Json,
    /// The Host blocks of an ssh_config file
    SshConfig,
    /// The hosts ssh already knows (~/.ssh/known_hosts)
    KnownHosts,
    /// The machines of your tailnet (`tailscale status --json`)
    Tailscale,
    /// An Ansible inventory (through `ansible-inventory --list`)
    Ansible,
}

/// An entry of the source that wasn't imported, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ignored {
    pub entry: String,
    pub reason: &'static str,
}

/// What a source yields: the connections to import and what it left out.
#[derive(Debug, Default)]
pub struct Parsed {
    pub hosts: Vec<HostData>,
    pub ignored: Vec<Ignored>,
}

/// `n entry` / `n entries`, for the counts in `Ignored::entry`.
fn entries(n: usize) -> String {
    if n == 1 {
        "1 entry".into()
    } else {
        format!("{n} entries")
    }
}

/// The contents of `path`, or of standard input for `-`.
pub fn read_input(path: &Path) -> Result<String> {
    if path.as_os_str() == "-" {
        let mut text = String::new();
        io::stdin()
            .read_to_string(&mut text)
            .context("reading standard input")?;
        return Ok(text);
    }
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

/// Standard output of the first of `programs` that is installed, run with
/// `args`; its error output only matters when it fails.
fn tool_output(programs: &[&str], args: &[&str]) -> Result<String> {
    for program in programs {
        let output = match Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .output()
        {
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e).with_context(|| format!("running '{program}'")),
            Ok(output) => output,
        };
        if !output.status.success() {
            bail!(
                "'{program} {}' failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        return String::from_utf8(output.stdout)
            .with_context(|| format!("'{program}' printed invalid UTF-8"));
    }
    bail!("'{}' not found (is it installed and in PATH?)", programs[0])
}

/// The port to store: ssh's default 22 is left out.
fn non_default_port(port: u16) -> Option<u16> {
    (port != 22).then_some(port)
}
