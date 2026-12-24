# 0038. Kubernetes is k3s on our Docker, off until asked for

- **Status:** Proposed. No product code was written. What was not tried is under *Open*.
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
  has for it, and they are in `kubectl describe pod`. Without that the pod gets an empty folder. With
  `type: Directory` kubelet looks first, and says in its own words that the folder does not exist.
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

They are in [`kernel.config`](../spikes/kubernetes/kernel.config), as they go into
`guest/kernel/hidecore.config`. On Debian 13 the computer's kernel loaded what it needed as modules.

### 6. What is left out of k3s, and what is set

`traefik`, `servicelb`, `metrics-server`, the cloud controller and the Helm controller are off:
nothing that was tried missed them. CoreDNS, the volume provisioner and network policies stay.

**kubelet never deletes images.** Its default is to do so once the disk is 85% full, which on a user's
own disk is a common day. On one that was 98% full it deleted two images of the user's that no
container used, and declared the node short of disk. With `image-gc-high-threshold=100`, and
`eviction-hard` with memory only, they stayed and the node was well. The images are Docker's, and
`docker image prune` is the user's to run.

For ports: a `NodePort` answers on `127.0.0.1` in the VM, where the agent is, a Service on its
cluster address, and a `LoadBalancer` service shows `localhost` once somebody writes that in its
status. That the agent does so, and the daemon listens on the service's port, is the proposal in
place of `servicelb`. It was tried with `kubectl`, not with code.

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
  The node says `NotReady` for a moment after a long sleep, and nothing comes of it.
- **One setting is not to be touched:** with the node's state told once a minute instead of the
  default, the first new pod after ten minutes waited 61 s.

While pods of the user's run, some 5% stay, beside what the pods do themselves. With all its memory k3s
takes about 290 MB of its own, 455 to 475 MB with the pages of its program. Neither goes away when it
is frozen, only when it is off. Both, and `GOMAXPROCS`, are to be measured on a Mac before the
first release with it.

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

Later on, a cluster comes back from a loss of power, four times out of four, but **without the last of
what it had said yes to:** 61 of 175 objects, 8 of 155, 38 of 228 and 4 of 275, each time the newest and
none before them. k3s does not sync its database at each write. Whether it can be told to, and what that
costs, is open. Sleep loses nothing: a computer that slept for five minutes in the middle of such
writes, and woke with its clock set right, had all 400 of them.

### 9. On Linux an administrator is asked once, for `cpuset`

k3s does not start without the cgroup controller `cpuset`, and systemd gives a user's services none
(seen on Debian 13 and Fedora 45). It ends after some 20 s with
`failed to find cpuset cgroup (v2)` in its log, and nothing else.

**There is no way around it.** A cgroup that the box owns has what `user@.service` hands on, and
no more. With a made-up list of controllers k3s's check passes, and then kubelet ends.

**When Kubernetes is turned on, and at no other time,** hideCore looks at the box's own controllers.
If `cpuset` is among them, nobody is asked. If not:

1. **The user reads what would change first,** in the app and on the command line: that it is one file,
   which one, that it is for the services of all users of this computer, that hideCore starts again after
   it, which stops containers, and the same as commands to run by hand:

   ```bash
   sudo mkdir -p /etc/systemd/system/user@.service.d
   printf '[Service]\nDelegate=cpuset\n' | sudo tee /etc/systemd/system/user@.service.d/hidecore.conf
   sudo systemctl daemon-reload
   ```

   By hand, the computer is started again after that. What is missing is said by `cgroups::missed`, as for
   the other controllers: `cpuset` is no longer one of the rare ones there once Kubernetes is wanted.
2. **Then the system asks for the password,** through polkit, as for the machines' IDs
   ([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)). Refused, or nobody there to ask:
   Kubernetes stays off, and everything else goes on.
3. **The session that is open gets it at once.** The same step writes `+cpuset` into the cgroups above the
   user's services, and then the user's own systemd is told (`daemon-reexec`) and hideCore starts again.
   Three services that ran, one of them held to one processor and one with limits, went on with the same
   process and on the same processors. To log out and in is no substitute: with lingering on, the user's services
   outlive that, and only a new start of the computer would do.
4. **The outcome is looked at, not assumed.** Once, systemd took the controller away again right after it
   was written, and gave it back by itself at the next login. So hideCore waits until the user's cgroup
   has it before it tells systemd, and if it does not come, says that the computer has to be started again.

**Another file of the administrator's with a `Delegate=` of its own** loses nothing: systemd adds the
names of all files up, in any order, and ours has only `cpuset`. A file that says `no`, or nothing, and
is read after ours wins, and hideCore then says what is missing. It does not ask again while its own
file is there.

**What takes it away:**

| | The file | What stays |
|---|---|---|
| Turning Kubernetes off | Stays | The next time nobody is asked |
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
- **Turned off,** its cgroups end, and its containers, firewall rules, links and mounts go. Tried in the
  box: a container of the user's went on with the engine's same process. Three settings of the
  network's stayed changed (`route_localnet` and two times of the connection table) until the engine
  started again, and on Linux the kernel's modules stay loaded until the computer does.
- **`br_netfilter` is one of those once somebody makes a network policy,** and not before. It is the
  computer's, not the box's: from then on what goes over a bridge there, such as one for virtual
  machines, goes through the computer's own firewall. Without k3s's controller for policies it is never
  loaded, but then a policy is accepted and does nothing, which is worse. So policies stay on, and the
  guide says this.
- **The cluster is kept.** Deleting it takes its state and its volumes, says so before, and leaves
  Docker's images.

## What is proposed, and was not tried

- **k3s comes from its own image, by digest,** when the cluster is turned on, by the way
  that machines' images come ([ADR 0023](0023-linux-machines.md), 2): 93 MB. So nothing of
  it is in the app.
- **kubeconfig:** a cluster, a user and a context called `hidecore`, and the current context
  stays the user's. Not written with `kubectl config`, which drops comments and fields it
  does not know and leaves a readable file readable with our key in it. Written by us
  instead: our three entries only, the file checked before and after, 0600, and
  not touched when it cannot be read. Renewed at each start: the certificate lasts a year.
- **`kubectl`** is fetched with the cluster if the user has none. It is about 60 MB, too
  much to put in the app for those who never ask.
- **Names:** `SERVICE.NAMESPACE.k8s.hidecore.localhost`, by the rules of
  [ADR 0021](0021-local-domains-are-names-under-localhost.md). No Ingress controller of
  ours: who needs one installs it, as a `LoadBalancer` service.
- **The app:** a switch in Settings, and the pages Pods and Services once it is on. Pods'
  containers are left out of Containers.

## What it needs of the rest

- **Guest protocol:** turn on, off and delete, with progress for the download; the
  cluster's state in the feed; its services with their ports; the kubeconfig's contents; a
  stream to a service's address.
- **`config.toml`:** whether it is on, and the port of its API on the host.
- **Agent:** the socket of 4, the mark of 8, freezing and waking, `/var/lib/kubelet` and k3s's folder in
  the docker environment, and pods left out of `ports.rs`' names.
- **Linux:** the question of 9, and its file in the packages' removal.
- **App:** the two pages and the switch.
- **Kernel:** the options above.

## Open

1. **Any Mac,** arm64, the kernel's boot time with the options, and k3s on Windows.
2. **Losing less at a loss of power** (8).
3. **Policies on Linux without `br_netfilter`** (10): only one match, `physdev`, asks for it.
4. **Which address the node gets** (3).
5. **What counts as nothing of the user's** (7) was tried with an empty cluster only. The agent has to
   learn of the first object before it freezes, and what waits for a time, such as a CronJob, keeps
   it awake.
6. **Licenses.** k3s and cri-dockerd are Apache-2.0. The other modules in k3s's program,
   and the programs beside it in its image, were not checked.
7. **Ingress on port 80** beside our names, and images for the other architecture in pods.
8. **`gateway-api-crd`,** a manifest of k3s's own, fails to apply at each start. Nothing else suffers.

## In which order

Each step usable:

1. On, off and delete from the command line, with the kubeconfig, the socket of 4 and the mark of 8. The
   kernel's options before it.
2. Freezing.
3. Services on the host's ports, and by name.
4. The app's pages.
5. Linux, with the question of 9.
6. Windows, once it was seen there.
