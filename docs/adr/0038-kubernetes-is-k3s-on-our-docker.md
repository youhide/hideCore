# 0038. Kubernetes is k3s on our Docker, off until asked for

- **Status:** Accepted. The first step, on, off and delete from the command line, is written and was
  tried in the box on Debian 13. What was not tried is under *Open*.
- **Date:** 2026-12-24

## Context

The roadmap has Kubernetes as an environment of its own
([ADR 0005](0005-one-vm-many-environments.md)), and Pods and Services as pages of the app. The
owner decided what it is to be: k3s, off until the user asks, costing nothing while it is off,
and running the images of our Docker without a registry. Who has just run `docker build -t app .`
should be able to run `app` in a pod.

k3s v1.37.4+k3s1 was tried in the guest's own base image in QEMU, in the box on Debian 13
([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)), and by hand on a cloud
VM, x86_64 all three. The conditions, numbers and scripts are in
[the spike](../spikes/kubernetes.md). All times and loads here are those of virtual machines.

## Decision

### 1. Pods are containers of our Docker

k3s runs with `--docker`: the cri-dockerd inside it asks our `dockerd` for every container.
An image that was just built runs in a pod with no import and no second copy.

- *One containerd for both,* with Docker moved to the namespace `k8s.io`: works too, and
  keeps pods out of `docker ps`. But `docker images` fills with `sha256:` names, and
  `docker image prune -a` deleted the images of running pods, so that the next replica did
  not start. Turned down.
- *A containerd of k3s's own, with an import:* a second copy of each image, at every build.
  `node:24` took 14 s and 1.6 GB. Turned down.

What it costs: k3s calls `--docker` experimental, cri-dockerd is one more project to
depend on (k3s keeps a fork), and `docker ps` lists the pods' containers. They have labels
(`io.kubernetes.pod.name` and others) by which the app can tell them apart.

### 2. An environment that enters Docker's

It has its own root, mounts, hostname and state on the data disk. It cannot be as separate
as a machine is, since its pods are Docker's:

| | Whose | Why |
|---|---|---|
| Processes | Docker's | cri-dockerd finds a pod's network at `/proc/PID/ns/net` |
| cgroups | Docker's | kubelet makes the pods' cgroups, and dockerd puts containers in them |
| `/var/lib/kubelet` | Shared, mounts included | kubelet mounts secrets and volumes there, and dockerd hands them on |
| `/var/lib/docker`, `docker.sock` | Docker's | The containers' logs and `resolv.conf` |
| k3s's folder | At the same path in both | Volumes of the cluster are folders in it |
| Network | The VM's, or the box's, as Docker's is | |

**k3s starts in a cgroup whose name ends in `.scope`.** With another name it takes `dockerd` and
`containerd` into its own cgroup within seconds. Then whoever freezes or ends the cluster's cgroup
does it to the engine: turned off that way, a container of the user's that had nothing to do with
the cluster ended with 137, and frozen that way, every `docker` command hung. With `.scope` k3s
leaves Docker where it is, and both work. It is a rule of k3s's own for systemd, so a test has to
look at `dockerd`'s cgroup at each new k3s.

### 3. The node has an address of its own

A `dummy` interface with a fixed private address, given to k3s as the node's. The VM was
started again with another address on `eth0`: the cluster came back, and the kubeconfig had
not changed. Which address, and how a clash with the user's networks is found, is open.

### 4. The agent stands between cri-dockerd and Docker

k3s is given a socket of the agent's instead of Docker's. All goes through as it is, except for:

- **Images that were built here.** `image: app` without a tag means `Always`, and Kubernetes asks a
  registry. Docker knows where an image is from (`Identity` in `docker inspect`): one that was
  not pulled from the repository of its own name is answered for, without a registry. An image built
  again under the same tag was the one that the next pod ran, four times out of four, with
  `Always`, with `Never` and after `kubectl rollout restart`. An image from `docker load` counts as
  one from here too.
- **`hostPath` of a folder that is not shared.** It is refused with the words that `docker run -v`
  has for it, and they are in `kubectl describe pod`. Without that the pod gets an empty folder. What
  counts is whether anything is mounted on the way to it, not whether it is there: with
  `type: DirectoryOrCreate` kubelet has made one by then, in the engine. The empty one goes again, or
  `docker run -v` would find it. One that does not exist in a shared folder is made, by Docker or by
  kubelet, as `docker run -v` does. With `type: Directory` kubelet looks first, and says in its own words
  that it "is not a directory", also of one that does not exist: Docker is never asked, so there is no place for
  ours.
- **The list of containers and the look at an image,** from memory until Docker tells of an event.
  See 7.

### 5. The kernel gets fifteen options

For the guest of macOS. They add 73,728 bytes (1.1%) to the x86_64 `bzImage`, and 128,384 bytes to the
code in memory, for everyone, since the kernel has no modules. The size of each by itself was not
measured.

| For | Options |
|---|---|
| Services: k3s's own check asks for these | `IP_NF_TARGET_REJECT`, `NETFILTER_XT_MATCH_COMMENT`, `NETFILTER_XT_MATCH_MULTIPORT`, `NETFILTER_XT_MATCH_STATISTIC` |
| The same with IPv6 | `IP6_NF_TARGET_REJECT` |
| Services that keep a client at one pod | `NETFILTER_XT_MATCH_RECENT` |
| Network policies | `IP_SET`, `IP_SET_HASH_IP`, `IP_SET_HASH_IPPORT`, `IP_SET_HASH_NET`, `NETFILTER_XT_SET`, `NETFILTER_XT_MATCH_PHYSDEV`, `NETFILTER_NETLINK_LOG`, `NFT_LIMIT`, `NFT_LOG` |

They are in `guest/kernel/hidecore.config`. On the Intel Mac the file is 73,728 bytes larger and the VM
has 120 kB less memory. Eight starts with the options and eight without, in turns, showed no
difference above the noise of a Mac that was busy. On Debian 13 the computer's kernel loaded what it needed as modules.

### 6. What is left out of k3s, and what is set

`traefik`, `servicelb`, `metrics-server`, the cloud controller and the Helm controller are off:
nothing that was tried missed them. CoreDNS, the volume provisioner and network policies stay.

**kubelet never deletes images.** Its default is to do so once the disk is 85% full, which on a user's
own disk is a common day. On one that was 98% full it deleted two images of the user's that no
container used, and declared the node short of disk. With `image-gc-high-threshold=100`, and
`eviction-hard` with memory only, they stayed and the node was well. The images are Docker's, and
`docker image prune` is the user's to run.

In place of `servicelb` the daemon listens on the ports itself: see 13.

### 7. A cluster in which nothing of the user's runs is frozen

An idle cluster is not idle: 13 to 14% of one processor of the cloud VM, where Docker alone takes 0.1%.

| What is done | k3s | Docker | All, with the system's pods |
|---|---:|---:|---:|
| Nothing | 6.7–7.1% | 6.2–6.7% | 13.3–14.3% |
| Containers and images answered from memory (4) | 5.7% | 0.2% | 6.4% |
| The same, and k3s on two processors (`GOMAXPROCS=2`) | 4.6% | 0.2% | 5.3% |
| The same, on one | 3.8% | 0.2% | 4.5% |
| Frozen | 0 | 0.1% | 0.1% |

- **Half of it is one question.** kubelet asks for the list of containers 203 times a minute, by two
  clocks that no setting changes. From memory, that costs next to nothing, and news still arrives:
  a pod ran after 0.8 s, and a container that was killed was noticed after 1.5 s.
- **The other half has no one cause.** Leases, the state's own polling, k3s reading its manifests
  again every 15 s, and Go's timers. Turning off the elections of a leader and network policies
  changed nothing. So settings do not take it away.
- **So the cluster freezes with nothing of the user's in it,** which is: no pod, and no object that
  makes pods (a CronJob too), outside `kube-system`. k3s and the system's pods stop through their
  cgroups, and no longer count as something that runs, so that the VM or the box may freeze as it
  would without a cluster ([ADR 0010](0010-memory-comes-back-by-stopping.md)). A connection to the
  cluster's API wakes it.
- **It wakes at once.** After one, ten and fifteen minutes `kubectl` had its answer in 0.3 to 0.8 s,
  and a new pod ran after 1.4 to 1.6 s, on the cloud VM. No pod was replaced and none started again.
  The node says `NotReady` for a moment after a long sleep. Nothing may come of it: see "Tried since".
- **One setting is not to be touched:** with the node's state told once a minute instead of the
  default, the first new pod after ten minutes waited 61 s.

How it is done:

- **The agent decides it,** and not the daemon: every way to the API leads through the agent or through its network.
  Once nobody used the cluster for as long as `[idle]` `after` says, five minutes unless it is changed, it asks the cluster
  for pods and for the eight kinds that Kubernetes itself makes pods for or runs them as. Anything else that makes pods does so
  in a pod of its own. If something of the user's is there, it asks again a minute later, and not at all while Docker
  says that a pod of the user's runs. With `freeze = "never"` the cluster is not paused either.
- **What is made at that moment is not missed.** Between the question and standing still somebody could make the first
  object. Every write is in the state's files before k3s says that it is done (8), so the agent looks at the time and
  the size of those files before it asks and after k3s stands still. If anything was written, by whomever, the cluster goes on and
  is asked again a second later.
- **What waits for a time keeps it awake,** because it is an object: a CronJob, but also a job that is done until it is
  deleted, and a deployment with no replicas. That is the rule that can be told in a sentence. An object of the
  user's that makes no pod, such as a service, a secret or a volume that no pod has, does not.
- **Who wakes it:** a connection to the API, from the computer or from a container; the app's pages as they are opened; a
  service's name, and a port that nodes have for services. What stands still cannot say that somebody waits, so
  once a second the agent asks the kernel: whether the API's port has a connection that nobody took or bytes that nobody read,
  and whether the pods' processes are as many as they were. The last is for `docker exec` and `docker start`, whose
  process would stand still too, and for a pod that was killed.
- **Who keeps it awake:** a connection to the API for as long as it is open, `kubectl get --watch` too. The daemon's own
  request that stays open (13), and that of the app's pages, say that they only look: they have it go on once, as they are
  made, and hold nothing. The daemon does not make its own anew while the cluster is paused.
- **It counts as nothing that runs.** The engine then does what `[idle]` says, at once if nothing else used it meanwhile, as when a
  machine goes to sleep: by default it stops, and gives its memory back. The next request starts it and then the cluster,
  which takes as long as after `hidecore stop`.
- **It says so:** `hidecore status`, `hidecore kubernetes status` and Settings say "paused until it is used".

One thing goes unnoticed: a container of Docker's that asks the cluster's own DNS for a name. It gets no answer while the cluster is
paused, which has nothing of the user's to name then.

While pods of the user's run, some 5% stay, beside what the pods do themselves. With all its memory k3s
takes about 290 MB of its own, 455 to 475 MB with the pages of its program. Neither goes away when it
is frozen, only when it is off. On the Intel Mac Activity shows 366 to 374 MB for what runs the
cluster, over five minutes with no pods of the user's: that is what the app says before it is turned on.

### 8. The first start is whole, or begins anew

| What ended the first start | The next one |
|---|---|
| k3s killed after 0.5, 2, 5, 9, 14, 20 and 30 s | Good, seven of seven |
| Power lost after 6, 10 and 25 s | Never starts: files that were written are empty, a certificate first |
| Power lost after 15 s | Its API did not answer in six minutes |
| Power lost after 45 s | Good |

So the agent writes a mark once the API has answered and the cluster's folder was synced to the disk.
**Without the mark, the folder is emptied before k3s starts.** Nothing of the user's can be in it: the
kubeconfig is given out only after the mark. With it, power was cut at once, twice, and the cluster
came back both times.

**There is a second sign, beside the folder and not in it,** written before the kubeconfig is given out
for the first time. A folder without the mark and with that sign is not touched: hideCore says that
something is missing, and that `hidecore kubernetes delete` begins anew. Nothing is deleted on the word
of one missing file.

Later on, a cluster comes back from a loss of power, but with k3s's own settings **without the last of
what it had said yes to:** 61 of 175 objects, 8 of 155, 38 of 228 and 4 of 275, each time the newest and
none before them. Its database does not go to the disk at each write (`synchronous=NORMAL`). So k3s is
given the address of the same file with `_synchronous=FULL`: then none was lost of 181, of 42 and of 254.
It costs one `fsync` for each write: half a millisecond more on a cloud VM's disk.

Sleep loses nothing: a computer that slept for five minutes in the middle of such
writes, and woke with its clock set right, had all 400 of them.

### 9. On Linux an administrator is asked once, for `cpuset`

k3s does not start without the cgroup controller `cpuset`, and systemd gives a user's services none
(seen on Debian 13 and Fedora 45). It ends after some 20 s with
`failed to find cpuset cgroup (v2)` in its log, and nothing else.

**There is no way around it.** A cgroup that the box owns has what `user@.service` hands on, and
no more. With a made-up list of controllers k3s's check passes, and then kubelet ends.

**When Kubernetes is turned on, and at no other time,** hideCore looks at the box's own controllers.
If `cpuset` is among them, nobody is asked. If not:

1. **The user reads what would change first,** in the app and on the command line: that it is a file,
   which one, that it is for the services of all users of this computer, that a second one looks after the
   computer's bridges (10), that hideCore starts again after
   it, which stops containers, and the same as commands to run by hand:

   ```bash
   sudo mkdir -p /etc/systemd/system/user@.service.d
   printf '[Service]\nDelegate=cpuset\n' | sudo tee /etc/systemd/system/user@.service.d/hidecore.conf
   sudo systemctl daemon-reload
   sudo systemctl set-property --runtime user@$(id -u).service AllowedCPUs=0-8191
   ```

   What is missing is said by `cgroups::missed`, as for
   the other controllers: `cpuset` is no longer one of the rare ones there once Kubernetes is wanted.
2. **Then the system asks for the password,** through polkit, as for the machines' IDs
   ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)). Refused, or nobody there to ask:
   Kubernetes stays off, and everything else goes on.
3. **The session that is open gets it at once,** by the last of these lines. systemd hands a controller
   on that it has a use for itself, and a choice of processors is one. This choice is all that there can
   be, so that one that is added or turned on later is not kept out. An empty one hands nothing on. It
   holds until the computer starts again, when the file takes over: through six logins, two
   `daemon-reload` and a new start of hideCore. Then the user's own systemd is told (`daemon-reexec`) and
   hideCore starts again. Three services that ran, one of them held to one processor and one with
   limits, went on with the same process and on the same processors. To log out and in is no substitute:
   with lingering on, the user's services outlive that.
4. **The outcome is looked at, not assumed.** What is still missing after it is said, and that the
   computer has to be started again. To write `+cpuset` into the cgroups by hand was tried too: once,
   systemd took it away again at once.

**Another file of the administrator's with a `Delegate=` of its own** loses nothing: systemd adds the
names of all files up, in any order, and ours has only `cpuset`. A file that says `no`, or nothing, and
is read after ours wins, and hideCore then says what is missing. It does not ask again while its own
file is there.

**What takes it away:**

| | The file | What stays |
|---|---|---|
| Turning Kubernetes off | Stays | The next time nobody is asked |
| Deleting the cluster | Goes, if the user says so to a question of its own, with the same password | Else it says so, with the command |
| `hidecore delete` | Stays: it runs as the user, who may not | It says so, with the command that removes it |
| Removing the package | Goes, if it is as hideCore wrote it | A session that is open may keep the controller until the next start |
| Removing the AppImage | Stays: nothing of ours runs then | The guide has the command |

What stays does no harm by itself: the services of a user may choose processors among those they have.

**Without systemd** ([ADR 0043](0043-who-starts-hidecored-on-linux.md)) nothing is asked. Whoever
starts the session hands its cgroup on, and no file of ours would change that. If `cpuset` is there,
Kubernetes is offered as anywhere. If not, the switch says what is missing, and who has to give it.

**On macOS and Windows it is not needed,** as far as was seen: k3s ran in our guest, whose kernel has
`cpuset`, and the cgroups of the PC's WSL have it
([ADR 0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md)). k3s itself was not started on
WSL, and which of the options in 5 its kernel lacks is not known.

### 10. Off means nothing

- **Until it is turned on:** no process, no download, no file, and on Linux no question.
- **Turned off,** its cgroups end, and its containers go, those that had stopped too, with its firewall
  rules, links, mounts, logs and the settings of the kernel's that it changed, as they were before. So do
  its entries in the user's kubeconfig, which is again what it was, byte for byte, unless somebody else
  wrote in it. Pods of the user's that run stop with it: how many is said before.
- **The cluster is kept,** which is its state, its volumes, k3s itself, the images that it brought and
  `kubectl`. `hidecore kubernetes status` says so, and how much room that takes.
- **Deleting it takes all of that,** and says before what goes and how large each part is. The images are
  those from `rancher/` that were pulled for it and were not there before: Docker keeps one that a
  container of the user's was made of. Other images, containers and volumes are the user's, and stay.
- **To delete it can be part of turning it off:** `hidecore kubernetes off --delete`. It asks first,
  `--yes` answers, and with neither that nor a terminal nothing is deleted. In the app the question
  "Turn off Kubernetes?" has a checkbox for it, with the size and a line that it cannot be undone: never
  ticked beforehand, nor remembered. When it is ticked, the button says "Turn Off and Delete" and looks
  like one that deletes. Delete is in Settings too, for a cluster that is off.
- **`hidecore delete` does the same,** and turns it off for good. `hidecore leave` does not: an update by
  Homebrew runs it, and the containers and volumes stay then too.
- **What is left:** on Linux the kernel's modules until the computer starts again, and the files of 9. In
  the engine's firewall, tables with nothing in them, which only a new start of the engine takes away.

`scripts/check-kubernetes-gone.sh` compares before and after, once off and once deleted: rules, links,
mounts, cgroups, the kernel's settings, what Docker lists, the kubeconfig, the shell's files and
hideCore's folder.

- **`br_netfilter` is one of those once somebody makes a network policy,** and not before. The module is
  the computer's, but its settings are not: each network namespace has its own, and the box's stays on
  whatever the computer's is. With the computer's off a policy kept out whom it should, and with the
  box's off it did not. Loaded, it turns the computer's on as well, and from then on what goes over a
  bridge there, such as one for virtual machines, would go through the computer's own firewall.
- **So the step of 9 writes a second file,** `/etc/modprobe.d/hidecore.conf`, which has the computer's
  settings off as the module is loaded, as they are without it. It is an `install` line for modprobe, which
  is done before the module counts as loaded: who wants the settings on, as another Docker or a
  Kubernetes of the computer's own does, turns them on after that and finds them so. A setting in
  `sysctl.d` would come too early, or by a rule of udev's too late, and could undo theirs. Where the
  module is there already, somebody uses it, and the file is not written.
- **Without that file,** where nothing was asked because `cpuset` was there already, it is as the kernel
  has it, and the guide says so. Without k3s's controller for policies the module is never loaded, but
  then a policy is accepted and does nothing, which is worse.

### 11. Where it comes from, and how it is reached

- **k3s comes from its own image, by digest,** when the cluster is turned on for the first time, by the
  way that machines' images come ([ADR 0023](0023-linux-machines.md), 2): 93 MB from Docker Hub. So
  nothing of it is in the app, and hideCore passes none of it on. Its programs go beside the cluster, and
  the image goes at once.
- **Its licenses:** k3s and cri-dockerd are Apache-2.0. The 470 modules in its programs are under
  Apache-2.0, MIT, BSD or ISC, and nine under MPL-2.0. Beside them the image has programs under the GPL
  and LGPL, such as busybox, iptables and ipset, whose sources k3s's publisher names in
  `k3s-io/k3s-root`. The image has no texts of licenses. The guide says what is downloaded and from
  where.
- **kubeconfig:** a cluster, a user and a context called `hidecore`. Who has a current context keeps it;
  who has none, or no file, gets ours, so that `kubectl get pods` works. Not written with
  `kubectl config`, which drops comments and fields it does not know and leaves a readable file readable
  with our key in it. Written by us instead: our three entries only, the file checked before and after,
  0600, and not touched when it cannot be read. Renewed at each start: the certificate lasts a year.
- **`kubectl`** is fetched if the user's terminals find none: some 60 MB from `dl.k8s.io`, by its SHA-256,
  into hideCore's own folder. Too much to put in the app for those who never ask. It goes with the cluster.
  On Windows it is beside `hidecore.exe` in the installed app: that folder is at the end of the user's `PATH`
  already ([ADR 0030](0030-docker-commands-go-to-hidecore.md)), which so has no new entry, and another `kubectl` in it
  comes first. The app's removal takes it along, also where the cluster stays: an app that is installed
  later fetches it when Kubernetes is turned on again. One that runs cannot be deleted on Windows: it is
  renamed, and deleted the next time. Its tests ran on Wine; no Windows has tried it yet.

### 12. What the app shows

- **The switch is in Settings.** On says first what is fetched and how large that is, what it costs while
  it is on, and on Linux what the password is for and that running containers stop. Then each step shows
  as it goes, with the bytes where they are known. It goes on while another page is looked at, and can be
  given up until the cluster is on. What fails is said there, with a button to try again.
- **Off is the question of 10,** and so is Delete for a cluster that is off.
- **Pods and Services are in the sidebar while Kubernetes is on,** and not otherwise: also not in the menu,
  nor by their key, and no other section's key changes with them.
- **The daemon asks the API server, and the app asks the daemon.** One list and watch of pods and one of
  services serve all windows. It begins with the first page that shows them and ends with the last, so that
  nobody is asked while nobody looks. The key stays in the daemon's memory, and what the API server says is
  limited in size and has no control characters when it reaches the screen.
- **A pod's state is what `kubectl get pods` says,** asked for as a table, so that no rule for it is ours.
- **Deleting a pod names its UID:** a new pod by the same name is not the one that was meant. The question
  says what makes a new one, or that nothing does.
- **Logs and shells go through Docker,** as a container's do (1).
- **What is Kubernetes' own is only looked at:** the pods and services of `kube-system`, `kube-public` and
  `kube-node-lease`, and the service `kubernetes`.
- **Pods' containers are not in Containers, Projects or the menu bar's item.** Activity has one line for each
  pod, with what its containers use together, they count among the containers, and what runs the cluster is a
  part of its own under "Where the memory goes". On another computer (ADR 0039), where there are no pages for
  pods, they are containers as any other.
- **A service says how to reach it:** where its ports are on this computer (13), with *Open in the Browser*, and for
  the others the `kubectl port-forward` of each TCP port, ready to copy.

Tried on Linux with the app, the daemon's own code and a real k3s 1.37.4 on a Docker beside them: the lists
as pods came, failed, ended and were made anew, the logs of a pod with two containers, a shell, deleting a
pod, off and on. The engine was a stand-in there, so its steps were not k3s's own.

Then whole, on a Fedora 45 in an emulated computer, with the real engine: on from Settings with the
administrator's step (allowed by a rule, so nobody typed a password), the restart, the downloads, pods and
a service, the `port-forward` line that the page gives, off with the cluster deleted, by keyboard but for the last
button, and the administrator's files taken back. On two emulated processors k3s was too slow for its own
deadlines and did not come up in 12 minutes; on four it was on in 3 minutes and 20 seconds. Neither says anything of
a real computer.

On the Intel Mac, on 2026-12-25, through the app's own pages in a hideCore apart: on in about 25 seconds with
the download, two pods of a deployment, one with two containers and their logs, one whose image does not
exist, a service, Activity's sums, and off with the cluster deleted in 3 seconds. Afterwards Docker had the
containers of before, and none of the cluster's. Not tried: Windows, and the password's own window.

### 13. A service's ports are on this computer

- **Which:** a `LoadBalancer` has its own ports, a `NodePort` the one that each node has. The node port of a
  load balancer is not open beside its own. TCP and UDP.
- **Only on `127.0.0.1` and `::1`,** whatever the service says. Nothing in a manifest opens a port to the network.
- **The daemon listens,** with the code for Docker's published ports, so a port that something else has is said
  in the same words and tried again every five seconds. Each connection goes to the node port, which kube-proxy has on
  the engine's loopback too: nothing in the engine is new for it. A load balancer that is told to have none
  (`allocateLoadBalancerNodePorts: false`) is therefore not reached, and that is said.
- **Who goes first** where several want a number: a container that publishes it, then the oldest service, then a
  machine. On port 80 the names stay (ADR 0021), and what is not for a name goes to the service.
- **`kubectl get service` shows `localhost`** for a load balancer once all its ports are open, and `<pending>` until
  then. It is a name and not `127.0.0.1`: for an address kube-proxy makes a rule, and would take that port of
  the engine's own loopback. One that has another address already, or a `loadBalancerClass`, is somebody else's, and its
  status is left alone.
- **The daemon follows the services for as long as the cluster is on,** also while no window is open. That is one
  request that stays open, and tells when something changes. It neither keeps a cluster awake nor wakes one (7).

Tried on Fedora 45 in the box, in a VM: load balancers and a node port answered on `localhost` over IPv4
and IPv6, and not on the computer's address in its network. One whose port another program had, or a container then
published, went back to `<pending>` and said why, and had it again within ten seconds of the port being free. The same
for port 80, which Linux keeps from its users.

On the Intel Mac, on 2026-12-25: a load balancer over IPv4 and IPv6 and not on the Mac's address in its network,
a node port, UDP both ways, and all of `scripts/check-kubernetes.sh`, also with `/Users` not shared. macOS and
Windows let two programs have one port, one of them on the loopback only: a service does not take it from a program that has it
on every address, and had it four seconds after that one ended. Not tried: Windows, and port 80 on a Mac.

### 14. A service has a name

By the rules of [ADR 0021](0021-local-domains-are-names-under-localhost.md), with what is said here.

- **`SERVICE.NAMESPACE.k8s.hidecore.localhost`,** also in the namespace `default`: one form, in the order that the
  cluster's own names have. A short one for `default` would change what it means when a project gets the
  same name.
- **Nobody loses a name to it.** Names of containers, projects and machines have one part or two, and a third only as the
  number of a port in front. That is the one place where they meet: Kubernetes may allow a service called `3000`, and a
  project called `k8s` may have a service `default`. A container goes first then, and a machine, and the service last. A project or a
  machine called `k8s` keeps that name, and `k8s` alone and `NAMESPACE.k8s` lead nowhere.
- **Which services:** all of the user's that have an address in the cluster, so `ClusterIP` too: that is what most are,
  and the reason for names. Not what is Kubernetes' own (12). One without an address (`clusterIP: None`) or an
  `ExternalName` gets a page that says why, or no name.
- **Which port:** the first that applies:
  1. the label `hidecore.http.port` on the service, if it has such a port; `none` gives it no name;
  2. the only TCP port called `http`, `web` or `http-…`, as many manifests have it;
  3. as for a container: 80, 8080, or the only one that is not of a well-known database, queue or TLS.

  Otherwise it is a page with a link to each, such as `9090.SERVICE.NAMESPACE.k8s`.
- **The way:** the daemon asks the agent for the address and port that the service has in the cluster, and kube-proxy chooses the
  pod, for each connection. The agent connects to nothing outside of `10.43.0.0/16`, whoever asks. A service that has no pod ready says so.
- **What is for a service stays in the engine.** Linux knows no way to `10.43.0.0/16` but kube-proxy's rules. Without one of
  them, for a port that a service does not have or while Kubernetes starts, a request took the default route, to whoever has that address in
  the user's network. So the range has a route to the node's own link (3), which leads nowhere. That holds for containers and pods too.
- **HTTP on the names' port and HTTPS on theirs,** as for containers. The daemon ends TLS, so a service that speaks only TLS
  itself has no page.
- **It is there while Kubernetes is on.** Turned off, its names lead nowhere, at once, and the list of names has none of them.
  While it starts, and after the engine slept, a request for one waits a moment, and then says that Kubernetes is
  starting, in a page that loads itself again until it is on. A request wakes a stopped engine for a service that was there:
  its pods come back with the cluster.
- **What it opens:** every program on this computer reaches such a service, as it does a container by its name. In the cluster the
  request comes from the node, which a network policy does not keep out. `domains.enabled = false` turns all names off.
- **The daemon knows the services already** (13), so nothing more is asked of the cluster.
- **No Ingress controller of ours:** who needs one installs it, as a `LoadBalancer` service. Its own host names do not end in
  ours, so what comes to port 80 for them goes to it.

## What it needs of the rest

- **Guest protocol:** turn on, off and delete, with progress for the download; the
  cluster's state in the feed; the kubeconfig's contents; a stream to a service's address.
- **`config.toml`:** whether it is on, and the port of its API on the host.
- **Agent:** the socket of 4, the mark of 8, freezing and waking, `/var/lib/kubelet` and k3s's folder in
  the docker environment, and pods left out of `ports.rs`' names.
- **Linux:** the question of 9, and its files in the packages' removal.
- **Kernel:** the options above.

## Open

1. **arm64,** and with it any Mac with Apple silicon.
2. **What `_synchronous=FULL` costs on a Mac** (8). On Linux it was half a millisecond more for each write, and
   an `fsync` every two seconds while nothing happens.
3. **What to do when the node's address (3) is one of the user's networks'.** It is `10.41.0.1`, and pods
   and services have `10.42.0.0/16` and `10.43.0.0/16`.
4. **Images for the other architecture** in pods.
5. **`gateway-api-crd`,** a manifest of k3s's own, fails to apply at each start, and is tried again for as long as
   the cluster runs: 28 times in a trial of a few hours. Nothing else suffers.
6. **On Windows all WSL distributions share one kernel,** and most of their network. The cluster's `dummy` module
   leaves a `dummy0` there, down and without an address, until WSL ends. Where nobody loaded `br_netfilter`
   before, the first network policy does, and the bridges of other distributions may then go through their
   `iptables`. That was not tried.

## Tried since

- **On the Intel Mac and on a Windows 11 computer,** with `scripts/check-kubernetes.sh`: all of it passes. On
  Windows the first `on` took 48 s with the downloads. A cluster that was stopped answered again 11 s after the
  engine was asked to start, with what its volume had. After `off` a kubeconfig that was there before was the
  same to the byte.
- **`kubectl port-forward` failed everywhere** until the engine had `socat`, which cri-dockerd runs for it. The
  check has it now.
- **Names of services (14)** on Fedora 45 with k3s 1.37.4, Kubernetes' own rules in `iptables`: twelve kinds of service, one
  called `3000` among them, each did as said above. So did HTTPS with a certificate of the user's, Kubernetes off and on, and
  the page of the app. While the engine started, an early trial's request for a service got its answer from outside of the
  engine: that is what the route is for, and after it none did. A paused engine went on for a
  request, by a name or on a load balancer's port, which took 0.15 s; before, it closed those ports as it paused. Not tried: a Mac,
  Windows, and a computer whose own network has `10.43.0.0/16`.
- **An empty cluster that pauses (7)** on Fedora 45, on an emulated computer that is many times slower than a real one: the
  numbers are to be compared with each other only. All of the engine with an empty cluster and one container that does nothing
  took 59% of one processor, and 1.3% once the cluster was paused; its memory stayed, 462 MB and 429 MB. The first answer of
  `kubectl` took 5.0 s right after it paused, 6.0 s after one minute, 6.1 s after ten and 6.9 s after thirty, and 1.4 s
  awake. A new pod ran after 12, 23 and 25 s, and after 15 s awake.
- **What wakes it and keeps it awake,** there too: `kubectl`, a container that asks the API, `docker exec` and `docker kill` in one
  of its pods, a service's name and a node port wake it. A CronJob that is not due, a deployment with no replicas and
  `kubectl get --watch` kept it awake.
- **A clock that jumps:** 8 hours ahead while it was paused, and once more while it was awake with a CronJob. The node stayed
  `Ready`, new pods ran, and the CronJob went on by itself, after one try that was refused because its
  key had run out. Not tried: a computer that really sleeps, and one paused for so long that a certificate runs out,
  which k3s renews only when it starts.
- **The engine stopped 14 s after the cluster paused,** with nothing else in it. `kubectl` then asks for an engine that starts:
  it waits 10 s for each of five tries, says so for each, and gave up before the emulated computer was ready. A
  cluster on a computer of today's answered 11 s after the engine was asked to start.
- **The same on the Intel Mac** (2026-12-25, with `after = "60s"`): all of the VM took 33.5% of a processor with an empty
  cluster, and 1.7% once it was paused. The first `kubectl` took 0.14 s then. With the engine stopped too it took 7.5 to
  9.9 s in five tries, and never said "TLS handshake timeout", which comes at 10 s. `scripts/check-kubernetes.sh` passed whole
  with `PAUSES=1`.

- **A service of the user's in an engine that froze for seven minutes,** there too. A node that has said nothing for 50 s is
  taken for lost by Kubernetes, and its pods leave their services until it speaks again. After the freeze that was so for some
  ten seconds: of the requests on the node port one got no answer, and of those by name one got `502`. k3s now gets
  `node-monitor-grace-period=8760h`, a year: in a cluster of one node, who looks at it sleeps when it does. Three times more, and
  all 137 requests got `200`. The node still says `NotReady` for some ten seconds, which is the kubelet's own word until it has
  looked at its containers once. No pod left a service for that, except one for two seconds in two of the trials, whose
  own readiness probe ran out of time on this slow computer. No pod was replaced or started again.

- **A cluster frozen for 2 hours and 15 minutes on Windows 11** (2026-12-25, `freeze = "no-traffic"`), with one nginx pod
  that has probes. Nothing woke it in that time. All 160 requests of the 40 seconds after it got their answer, half of
  them on a load balancer's port and half by name: the first ones in 80 and 78 ms, those in the middle in 2.4 and 2.6 ms. No
  pod was replaced or started again, and the clock was right within 1 ms a minute later. The node said `NotReady` for ten
  seconds. That was one pause and one service, on a computer that did not sleep.

## In which order

Each step usable:

1. On, off and delete from the command line, with the kubeconfig, the socket of 4 and the mark of 8. The
   kernel's options before it.
2. Freezing. *Done (7).*
3. Services on the host's ports. *Done (13).* And by name. *Done (14).*
4. The app's pages. *Done (12), before 3.*
5. Linux, with the question of 9.
6. Windows, once it was seen there.
