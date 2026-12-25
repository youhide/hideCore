//! What a cluster leaves in the engine's network, taken away when it is off. Docker and the
//! user have rules there too: only what is Kubernetes' own is named.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use super::{ADDRESS, LINK, SERVICES};
use crate::reaper::reaper;

/// The kernel's settings that k3s and its kubelet change, and to what. `None`: that depends on
/// the computer. Those that the box may not write stay as they are, which is no news.
const SETTINGS: [(&str, Option<&str>); 14] = [
    ("net/ipv4/conf/all/route_localnet", Some("1")),
    ("net/ipv4/conf/all/forwarding", Some("1")),
    ("net/ipv4/conf/default/forwarding", Some("1")),
    ("net/ipv6/conf/all/forwarding", Some("1")),
    ("net/ipv6/conf/default/forwarding", Some("1")),
    ("net/netfilter/nf_conntrack_max", None),
    (
        "net/netfilter/nf_conntrack_tcp_timeout_established",
        Some("86400"),
    ),
    (
        "net/netfilter/nf_conntrack_tcp_timeout_close_wait",
        Some("3600"),
    ),
    ("vm/overcommit_memory", Some("1")),
    ("vm/panic_on_oom", Some("0")),
    ("kernel/panic", Some("10")),
    ("kernel/panic_on_oops", Some("1")),
    ("kernel/keys/root_maxkeys", Some("1000000")),
    ("kernel/keys/root_maxbytes", Some("25000000")),
];

/// The settings as they were before the cluster.
pub struct Settings(Vec<(&'static str, Option<&'static str>, String)>);

impl Settings {
    pub fn now() -> Self {
        let now = |(name, theirs)| Some((name, theirs, setting(name)?));
        Self(SETTINGS.into_iter().filter_map(now).collect())
    }

    /// Puts back what Kubernetes changed, and nobody after it.
    pub fn put_back(&self) {
        for (name, theirs, before) in &self.0 {
            let now = setting(name);
            let is_theirs = theirs.is_none_or(|theirs| now.as_deref() == Some(theirs));
            if now.as_ref() == Some(before) || !is_theirs {
                continue;
            }
            if let Err(error) = std::fs::write(Path::new("/proc/sys").join(name), before) {
                log!("what Kubernetes set: {name}: {error}");
            }
        }
    }
}

fn setting(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(Path::new("/proc/sys").join(name)).ok()?;
    Some(text.trim().to_owned())
}

const IP: &str = "/sbin/ip";

/// The links that flannel and we make.
const LINKS: [&str; 3] = ["cni0", LINK, "flannel.1"];

/// The node's own address, whatever the network's: the cluster is bound to it.
pub fn make_link() -> io::Result<()> {
    let ip = |args: &[&str]| run(Command::new(IP).args(args));
    if !Path::new("/sys/class/net").join(LINK).exists() {
        ip(&["link", "add", LINK, "type", "dummy"])?;
    }
    ip(&["addr", "replace", &format!("{ADDRESS}/32"), "dev", LINK])?;
    ip(&["link", "set", LINK, "up"])?;
    // What Kubernetes' own rules do not take ends here. By the default route it would leave
    // the engine, for whoever has that address in the user's network.
    ip(&["route", "replace", SERVICES.1, "dev", LINK])
}

/// Whether there is a cluster's network.
pub fn is_linked() -> bool {
    Path::new("/sys/class/net").join(LINK).exists()
}

fn run(command: &mut Command) -> io::Result<()> {
    let (exit, _, said) = reaper().output(command)?;
    match exit.code {
        Some(0) => Ok(()),
        _ => Err(io::Error::other(format!("{command:?}: {}", said.trim()))),
    }
}

/// `sets` is the program that knows the sets of addresses: k3s has one, the engine has none.
pub fn network(sets: &Path) {
    let done = [
        rules("iptables"),
        rules("ip6tables"),
        // After the rules, which hold them.
        forget_sets(sets),
        links(),
    ];
    for error in done.into_iter().filter_map(Result::err) {
        log!("what Kubernetes left in the network: {error}");
    }
}

fn links() -> io::Result<()> {
    for link in LINKS {
        if Path::new("/sys/class/net").join(link).exists() {
            run(Command::new(IP).args(["link", "del", link]))?;
        }
    }
    Ok(())
}

fn rules(program: &str) -> io::Result<()> {
    let program = |what: &str| Command::new(format!("/usr/sbin/{program}-{what}"));
    let (exit, now, said) = reaper().output(&mut program("save"))?;
    if exit.code != Some(0) {
        return Err(io::Error::other(said.trim().to_owned()));
    }
    let Some(script) = without_ours(&now) else {
        return Ok(());
    };
    let mut command = program("restore");
    command
        // What is not named stays.
        .arg("--noflush")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    // From a file: the reaper has no way to write to a program.
    let file = Path::new("/run").join("hidecore-kubernetes-rules");
    let mut script_file = std::fs::File::create(&file)?;
    script_file.write_all(script.as_bytes())?;
    drop(script_file);
    command.stdin(std::fs::File::open(&file)?);
    let mut spawned = reaper().spawn(&mut command)?;
    let said = spawned.stderr.take().map(io::read_to_string);
    let exit = spawned.exit.recv().map_err(io::Error::other)?;
    let _ = std::fs::remove_file(&file);
    match exit.code {
        Some(0) => Ok(()),
        _ => {
            let said = said.transpose()?.unwrap_or_default();
            Err(io::Error::other(said.trim().to_owned()))
        }
    }
}

fn is_ours(chain: &str) -> bool {
    ["KUBE-", "CNI-", "FLANNEL-"]
        .iter()
        .any(|ours| chain.starts_with(ours))
}

/// A script for `iptables-restore` that takes Kubernetes' chains out of what `iptables-save`
/// said, and the rules that lead there. `None` when there is nothing.
fn without_ours(saved: &str) -> Option<String> {
    let mut tables: BTreeMap<&str, (Vec<&str>, Vec<&str>)> = BTreeMap::new();
    let mut table = "";
    for line in saved.lines() {
        if let Some(name) = line.strip_prefix('*') {
            table = name;
        } else if let Some(chain) = line.strip_prefix(':') {
            let chain = chain.split(' ').next().unwrap_or_default();
            if is_ours(chain) {
                tables.entry(table).or_default().0.push(chain);
            }
        } else if let Some(rule) = line.strip_prefix("-A ") {
            let chain = rule.split(' ').next().unwrap_or_default();
            let leads = rule.split(' ').any(|word| is_ours(word.trim_matches('"')));
            // The policies' controller has one that leads nowhere.
            let comply = rule.contains("comply to network policies");
            if !is_ours(chain) && (leads || comply) {
                tables.entry(table).or_default().1.push(rule);
            }
        }
    }
    if tables.is_empty() {
        return None;
    }
    let mut script = String::new();
    for (table, (chains, rules)) in tables {
        script.push_str(&format!("*{table}\n"));
        for rule in rules {
            script.push_str(&format!("-D {rule}\n"));
        }
        // Emptied first: they name one another.
        for chain in &chains {
            script.push_str(&format!("-F {chain}\n"));
        }
        for chain in &chains {
            script.push_str(&format!("-X {chain}\n"));
        }
        script.push_str("COMMIT\n");
    }
    Some(script)
}

fn forget_sets(program: &Path) -> io::Result<()> {
    if !program.exists() {
        return Ok(());
    }
    let (exit, names, _) = reaper().output(Command::new(program).args(["list", "-n"]))?;
    if exit.code != Some(0) {
        // A kernel without them has none.
        return Ok(());
    }
    for name in names.lines().filter(|name| is_a_set_of_ours(name)) {
        run(Command::new(program).args(["destroy", name]))?;
    }
    Ok(())
}

fn is_a_set_of_ours(name: &str) -> bool {
    let name = name.strip_prefix("inet6:").unwrap_or(name);
    name.starts_with("KUBE-") || name.starts_with("kube-router-")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAVED: &str = r#"# Generated by iptables-save
*nat
:PREROUTING ACCEPT [1:2]
:DOCKER - [0:0]
:KUBE-SERVICES - [0:0]
:KUBE-MARK-MASQ - [0:0]
:CNI-1234 - [0:0]
-A PREROUTING -m comment --comment "kubernetes service portals" -j KUBE-SERVICES
-A PREROUTING -m addrtype --dst-type LOCAL -j DOCKER
-A POSTROUTING -s 10.42.0.4/32 -m comment --comment "name: \"cbr0\" id: \"1\"" -j CNI-1234
-A DOCKER -i docker0 -j RETURN
-A KUBE-SERVICES -j KUBE-MARK-MASQ
COMMIT
*filter
:FORWARD DROP [0:0]
:FLANNEL-FWD - [0:0]
-A FORWARD -m comment --comment "rule to explicitly ACCEPT traffic that comply to network policies" -m mark --mark 0x20000/0x20000 -j ACCEPT
-A FORWARD -m comment --comment "flanneld forward" -j FLANNEL-FWD
-A FORWARD -j DOCKER-USER
COMMIT
*mangle
:DOCKER-X - [0:0]
COMMIT
"#;

    #[test]
    fn docker_s_rules_stay() {
        let script = without_ours(SAVED).unwrap();
        assert_eq!(
            script,
            r#"*filter
-D FORWARD -m comment --comment "rule to explicitly ACCEPT traffic that comply to network policies" -m mark --mark 0x20000/0x20000 -j ACCEPT
-D FORWARD -m comment --comment "flanneld forward" -j FLANNEL-FWD
-F FLANNEL-FWD
-X FLANNEL-FWD
COMMIT
*nat
-D PREROUTING -m comment --comment "kubernetes service portals" -j KUBE-SERVICES
-D POSTROUTING -s 10.42.0.4/32 -m comment --comment "name: \"cbr0\" id: \"1\"" -j CNI-1234
-F KUBE-SERVICES
-F KUBE-MARK-MASQ
-F CNI-1234
-X KUBE-SERVICES
-X KUBE-MARK-MASQ
-X CNI-1234
COMMIT
"#
        );
        assert_eq!(without_ours("*nat\n:DOCKER - [0:0]\nCOMMIT\n"), None);
    }

    #[test]
    fn only_its_sets() {
        assert!(is_a_set_of_ours("KUBE-SRC-ABC"));
        assert!(is_a_set_of_ours("inet6:kube-router-local-ips"));
        assert!(!is_a_set_of_ours("docker-ext-bridges-v4"));
    }
}
