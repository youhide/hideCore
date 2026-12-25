//! A cluster in which nothing of the user's is stands still until it is used (ADR 0038, 7):
//! k3s and the pods of its own take a part of a processor for nothing.
//!
//! The agent decides it, as every way to the cluster's API leads through it or its network.
//! What stands still cannot tell of anything, so once a second the kernel is asked whether
//! somebody waits.

use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::io;
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use hidecore_core::cgroups::Frozen;
use hidecore_core::kubernetes::API_PORT;

use super::{KEPT, Kubernetes, blocking, cgroups, here, kubectl, kubepods};

/// How often it is looked at.
const LOOKS: Duration = Duration::from_secs(1);

/// How long after something of the user's was there it is asked for again.
const AGAIN: Duration = Duration::from_secs(60);

/// Pods, and all that Kubernetes itself makes them for. What else makes any does so in a pod
/// of its own.
const PODS_AND_THEIR_MAKERS: &str = "pods,replicationcontrollers,deployments.apps,\
    replicasets.apps,statefulsets.apps,daemonsets.apps,jobs.batch,cronjobs.batch";

/// All that is not Kubernetes' own: see [`hidecore_core::kubernetes::is_system`].
const OF_THE_USERS: &str = "--field-selector=metadata.namespace!=kube-system,\
    metadata.namespace!=kube-public,metadata.namespace!=kube-node-lease";

/// Who uses the cluster, and whether it stands still.
#[derive(Default)]
pub(super) struct Gate {
    /// It is on: before and after, nothing is to stand still.
    is_on: bool,
    uses: usize,
    /// When it was used last.
    last: Option<Instant>,
    still: Option<Still>,
}

impl Gate {
    fn is_quiet(&self, after: Duration) -> bool {
        let long_ago = self.last.is_none_or(|last| last.elapsed() >= after);
        self.is_on && self.uses == 0 && long_ago
    }
}

/// A cluster that stands still, for as long as this is there.
struct Still {
    // First: its pods find it going.
    _k3s: Vec<Frozen>,
    _pods: Frozen,
    /// Who waited already.
    waiting: Waiting,
}

/// The cluster is used for as long as this is there.
pub struct Use(Arc<Kubernetes>);

impl Drop for Use {
    fn drop(&mut self) {
        let mut gate = self.0.gate();
        gate.uses -= 1;
        gate.last = Some(Instant::now());
    }
}

impl Kubernetes {
    fn gate(&self) -> MutexGuard<'_, Gate> {
        self.gate.lock().expect("never poisoned")
    }

    /// Has the cluster go on if it stands still, and keeps it from that.
    pub async fn used(self: &Arc<Self>) -> Use {
        {
            let mut gate = self.gate();
            gate.uses += 1;
            gate.last = Some(Instant::now());
        }
        let using = Use(self.clone());
        let this = self.clone();
        let _ = tokio::task::spawn_blocking(move || this.go_on(&mut this.gate())).await;
        using
    }

    fn go_on(&self, gate: &mut Gate) {
        if gate.still.take().is_some() {
            self.state.send_modify(|cluster| cluster.paused = false);
            log!("kubernetes: it is used, and goes on");
        }
    }

    /// From now on it may stand still, or no longer.
    pub(super) fn may_be_still(&self, may: bool) {
        let mut gate = self.gate();
        gate.is_on = may;
        gate.last = Some(Instant::now());
        self.go_on(&mut gate);
    }

    /// Has the cluster stand still whenever nothing of the user's was in it, and nobody used
    /// it, for as long as `after`.
    pub(super) async fn rest(self: &Arc<Self>, after: Option<Duration>) -> Infallible {
        let Some(after) = after else {
            std::future::pending::<()>().await;
            unreachable!("it never ends");
        };
        let mut next = Instant::now();
        loop {
            tokio::time::sleep(LOOKS).await;
            let this = self.clone();
            let may_ask = Instant::now() >= next;
            match blocking(move || this.look_whether_idle(after, may_ask)).await {
                Ok(true) => {}
                Ok(false) => next = Instant::now() + AGAIN,
                Err(error) => {
                    log!("kubernetes: it does not stand still: {error}");
                    next = Instant::now() + AGAIN;
                }
            }
        }
    }

    /// `false`: something of the user's is there, and will be for a while.
    fn look_whether_idle(&self, after: Duration, may_ask: bool) -> io::Result<bool> {
        {
            let mut gate = self.gate();
            if let Some(still) = &gate.still {
                // Rather going for nothing than standing still for good.
                if Waiting::now().map_or(true, |now| now.is_more_than(&still.waiting)) {
                    gate.last = Some(Instant::now());
                    self.go_on(&mut gate);
                }
                return Ok(true);
            }
            if !may_ask || !gate.is_quiet(after) {
                return Ok(true);
            }
        }
        // Docker says so for nothing.
        let runs = |running: &tokio::sync::watch::Receiver<_>| {
            let running: &crate::ports::Running = &running.borrow();
            running.pods > 0
        };
        if self.running.get().is_some_and(runs) {
            return Ok(false);
        }
        // Before it is asked: what somebody makes meanwhile is written there.
        let written = Written::now()?;
        let question = ["get", PODS_AND_THEIR_MAKERS, "-A", OF_THE_USERS, "-o=name"];
        if !kubectl(&question)?.trim().is_empty() {
            return Ok(false);
        }
        let mut gate = self.gate();
        if !gate.is_quiet(after) {
            return Ok(true);
        }
        let still = Still::new()?;
        // Its own work is written too: it is tried again soon.
        if let Some(still) = still
            && Written::now()? == written
        {
            gate.still = Some(still);
            self.state.send_modify(|cluster| cluster.paused = true);
            log!("kubernetes: nothing of the user's is in it: it stands still until it is used");
        }
        Ok(true)
    }
}

impl Still {
    /// `None`: somebody came at that moment.
    fn new() -> io::Result<Option<Self>> {
        // They would wait for k3s, and look like somebody who does.
        let pods = Frozen::new(&kubepods())?;
        let before = Waiting::now()?;
        let there = cgroups().into_iter().filter(|cgroup| cgroup.exists());
        let k3s = there.map(|cgroup| Frozen::new(&cgroup));
        let k3s = k3s.collect::<io::Result<Vec<_>>>()?;
        let waiting = Waiting::now()?;
        Ok((!waiting.has_others_than(&before)).then_some(Self {
            _k3s: k3s,
            _pods: pods,
            waiting,
        }))
    }
}

/// What the cluster has written so far. Every write is in these files before k3s says that it
/// is done.
#[derive(Debug, PartialEq, Eq)]
struct Written(Vec<(SystemTime, u64)>);

impl Written {
    fn now() -> io::Result<Self> {
        let folder = here(KEPT).join("rancher/k3s/server/db");
        let of = |file: &str| {
            let about = fs::metadata(folder.join(file))?;
            io::Result::Ok((about.modified()?, about.len()))
        };
        Ok(Self(vec![of("state.db")?, of("state.db-wal")?]))
    }
}

/// Who waits for a cluster that stands still.
#[derive(Debug, Default, PartialEq, Eq)]
struct Waiting {
    /// Connections to the API that nobody took yet.
    new: u64,
    /// What nobody read yet of those that are open, by both ends.
    unread: HashMap<String, u64>,
    /// The processes of its pods: `docker exec` and `docker start` add one that then stands
    /// still too, and one that was killed is to come back.
    processes: u64,
}

impl Waiting {
    fn now() -> io::Result<Self> {
        let mut waiting = Self::default();
        for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
            match fs::read_to_string(table) {
                // Without IPv6.
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                table => waiting.add(&table?),
            }
        }
        let processes = kubepods().join("pids.current");
        let processes = fs::read_to_string(processes)?;
        waiting.processes = processes.trim().parse().map_err(io::Error::other)?;
        Ok(waiting)
    }

    /// Adds what is said of the API's port in one of the kernel's tables.
    fn add(&mut self, table: &str) {
        const ESTABLISHED: &str = "01";
        const LISTEN: &str = "0A";
        let port = format!(":{API_PORT:04X}");
        for line in table.lines().skip(1) {
            let mut fields = line.split_whitespace().skip(1);
            let (Some(ours), Some(theirs), Some(state), Some(queues)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            if !ours.ends_with(&port) {
                continue;
            }
            let unread = queues.split_once(':').map_or("0", |(_, unread)| unread);
            let unread = u64::from_str_radix(unread, 16).unwrap_or(0);
            match state {
                LISTEN => self.new += unread,
                // Nobody waits in one that the other side has closed.
                ESTABLISHED if unread > 0 => {
                    self.unread.insert(format!("{ours} {theirs}"), unread);
                }
                _ => {}
            }
        }
    }

    fn is_more_than(&self, before: &Self) -> bool {
        self.new > before.new
            || self.processes != before.processes
            || self.unread.keys().any(|one| self.has_more_of(one, before))
    }

    /// The same, but for what k3s says to itself: some of it was on its way as it stopped.
    fn has_others_than(&self, before: &Self) -> bool {
        let mut open = self.unread.keys().filter(|one| !is_own(one));
        self.new > before.new || open.any(|one| self.has_more_of(one, before))
    }

    fn has_more_of(&self, one: &str, before: &Self) -> bool {
        self.unread.get(one) > before.unread.get(one)
    }
}

/// Whether both ends are the engine's own, by its loopback or the node's address.
fn is_own(both_ends: &str) -> bool {
    // As the kernel writes them: each four bytes the other way around.
    const LOOPBACK: &str = "00000000000000000000000001000000";
    const NODE: &str = "0100290A";
    let theirs = both_ends.split_once(' ').map_or("", |(_, theirs)| theirs);
    let address = theirs.split_once(':').map_or("", |(address, _)| address);
    address == LOOPBACK || address.ends_with(NODE) || address.ends_with("7F")
}

/// Whether a port is one that nodes have for services.
pub fn is_of_a_service(port: u16) -> bool {
    (30_000..=32_767).contains(&port)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when\n";

    fn waiting(lines: &str) -> Waiting {
        let mut waiting = Waiting::default();
        waiting.add(&format!("{HEAD}{lines}"));
        waiting
    }

    #[test]
    fn who_waits_is_in_the_kernels_table() {
        let nobody = waiting(
            "   0: 00000000000000000000000000000000:192B 00000000000000000000000000000000:0000 0A \
             00000000:00000000 00:00000000 00000000\n\
             1: 0000000000000000FFFF00000100007F:192B 0000000000000000FFFF00000100007F:C350 01 \
             00000000:00000000 00:00000000 00000000\n",
        );
        assert_eq!(nobody, Waiting::default());

        // Two connections to a port that nobody serves, one to another port.
        let new = waiting(
            "   0: 00000000000000000000000000000000:192B 00000000000000000000000000000000:0000 0A \
             00000000:00000002 00:00000000\n\
             1: 00000000:0050 00000000:0000 0A 00000000:00000009 00:00000000\n",
        );
        assert_eq!(new.new, 2);
        assert!(new.is_more_than(&nobody) && new.has_others_than(&nobody));
        assert!(!nobody.is_more_than(&new));

        // A container asks on a connection that it had.
        let asks = waiting(
            "   1: 0000000000000000FFFF00000100290A:192B 0000000000000000FFFF0000020011AC:C350 01 \
             00000000:0000002A 00:00000000\n",
        );
        assert!(asks.is_more_than(&nobody) && asks.has_others_than(&nobody));
        assert!(!asks.is_more_than(&asks));
        // It left instead.
        let left = waiting(
            "   1: 0000000000000000FFFF00000100290A:192B 0000000000000000FFFF0000020011AC:C350 08 \
             00000000:00000001 00:00000000\n",
        );
        assert!(!left.is_more_than(&nobody));
    }

    #[test]
    fn what_k3s_says_to_itself_does_not_keep_it_going() {
        let nobody = Waiting::default();
        for own in [
            "0100007F:192B 0100007F:C350",
            "0000000000000000FFFF00000100007F:192B 0000000000000000FFFF00000100007F:C350",
            "00000000000000000000000001000000:192B 00000000000000000000000001000000:C350",
            "0000000000000000FFFF00000100290A:192B 0000000000000000FFFF00000100290A:C350",
        ] {
            let to_itself = waiting(&format!("   1: {own} 01 00000000:00000010 00:00000000\n"));
            assert!(!to_itself.has_others_than(&nobody), "{own}");
            // Once it stands still, nothing more comes of it.
            assert!(to_itself.is_more_than(&nobody), "{own}");
        }
    }

    #[test]
    fn a_new_process_in_a_pod_is_somebody_who_waits() {
        let of = |processes| Waiting {
            processes,
            ..Waiting::default()
        };
        assert!(of(8).is_more_than(&of(7)) && of(6).is_more_than(&of(7)));
        assert!(!of(7).is_more_than(&of(7)));
    }

    #[test]
    fn it_is_quiet_only_while_it_is_on_and_nobody_uses_it() {
        let after = Duration::from_secs(60);
        let long_ago = Instant::now().checked_sub(after * 2).unwrap();
        let mut gate = Gate {
            is_on: true,
            last: Some(long_ago),
            ..Gate::default()
        };
        assert!(gate.is_quiet(after));
        gate.uses = 1;
        assert!(!gate.is_quiet(after));
        gate.uses = 0;
        gate.last = Some(Instant::now());
        assert!(!gate.is_quiet(after));
        gate.last = Some(long_ago);
        gate.is_on = false;
        assert!(!gate.is_quiet(after));
    }

    #[tokio::test]
    async fn who_uses_it_keeps_it_from_standing_still() {
        let kubernetes = Arc::new(Kubernetes::default());
        kubernetes.may_be_still(true);
        let (one, other) = (kubernetes.used().await, kubernetes.used().await);
        assert_eq!(kubernetes.gate().uses, 2);
        drop(one);
        assert!(!kubernetes.gate().is_quiet(Duration::ZERO));
        drop(other);
        assert!(kubernetes.gate().is_quiet(Duration::ZERO));
        kubernetes.may_be_still(false);
        assert!(!kubernetes.gate().is_quiet(Duration::ZERO));
    }

    #[test]
    fn the_namespaces_left_out_are_those_of_kubernetes() {
        let names = OF_THE_USERS
            .split(',')
            .map(|one| one.split_once("!=").unwrap().1);
        assert!(names.clone().all(hidecore_core::kubernetes::is_system));
        assert_eq!(names.count(), 3);
        assert!(!OF_THE_USERS.contains(' ') && !PODS_AND_THEIR_MAKERS.contains(' '));
    }
}
