# Kubernetes: k3s with our Docker

The trials behind [ADR 0038](../adr/0038-kubernetes-is-k3s-on-our-docker.md), of
2026-12-23 and 2026-12-24. The ADR says what is open. The scripts are in
[`kubernetes/`](kubernetes/).

## Conditions

- **k3s** v1.37.4+k3s1, the newest of its `latest` and `stable` channels, from its own
  image `rancher/k3s:v1.37.4-k3s1`
  (`sha256:df13d70f3ae9f8b4fc60516ef6c78d6f7da7367e41016611ed9a7f2e9b804f9a`).
- **By hand:** a cloud VM, x86_64, 4 processors, 15 GB, kernel 6.18.44, cgroup v1, Docker
  29.10.1. Root there may not lower `oom_score_adj`, which pods ask for, so `runc` was
  wrapped to leave that out (`by-hand/runc-here`), and kubelet was told to accept
  cgroup v1. Its times are a cloud machine's, not a Mac's.
- **In the guest:** the base image that CI built from 7d5f80c, with Docker 29.10.2, in
  QEMU without KVM, 4 processors, 6 GB, and a kernel built here with GCC 13.3 (CI has
  14.2). Its times are worthless as performance. Only yes-or-no answers and sizes count.
- **In the box on Linux:** Debian 13 (kernel 6.12, systemd 257, cgroup v2) in QEMU without KVM, 4
  processors, 5 GB, a debug build of hideCore that says 0.6.0, Docker 29.10.2. Its times are
  those of an emulated computer, and worthless as performance.
- Nothing ran on arm64, on a Mac or on Windows.

## The kernel

`k3s check-config` on the guest's configuration calls four options missing that it needs:
`IP_NF_TARGET_REJECT`, `NETFILTER_XT_MATCH_COMMENT`, `NETFILTER_XT_MATCH_MULTIPORT` and
`NETFILTER_XT_MATCH_STATISTIC`. Of the optional ones it misses `CGROUP_PERF`,
`CGROUP_HUGETLB`, `NET_CLS_CGROUP`, `CGROUP_NET_PRIO`, `RT_GROUP_SCHED`, `IP_SET`, and
what encrypted overlay networks take.

That list is not enough. With a first set the network policy controller failed: the
guest's `iptables` writes nftables, and turns `NFLOG` and `limit` into expressions of
nftables' own, which need `NFT_LOG` and `NFT_LIMIT`. `kubernetes/rules.sh` tries 16 things
that the cluster's programs write:

| Kernel | Taken | Refused |
|---|---|---|
| The guest's | `MARK`, `mark`, `addrtype`, `conntrack` | the three ipsets, `comment`, `REJECT`, `multiport`, `statistic`, `recent`, `limit`, `NFLOG`, `physdev`, `set` |
| With what `guest/kernel/hidecore.config` has now | all 16 | none |

| Built here, x86_64 | Before | With the options | More |
|---|---:|---:|---:|
| `bzImage` | 6,931,456 B | 7,005,184 B | 73,728 B (1.1%) |
| Code (`text` of `vmlinux`) | 12,063,761 B | 12,192,145 B | 128,384 B |

On the Intel Mac (macOS 15, 6.18.70) the kernel's file went from 6,996,992 to 7,070,720 bytes. Starts of
a development build, eight of each in turns, while the Mac did other work: 2,272 to 3,549 ms without the
options, median 2,556, and 2,191 to 3,818 ms with them, median 2,592. An idle VM took 0.53 and 0.51 s of
processor in 35 s, and had 120 kB less memory. Kubernetes itself was not started there.

## Three ways to Docker's images

| | Through Docker (`--docker`) | One containerd for both | A containerd of its own |
|---|---|---|---|
| How | cri-dockerd, which is inside k3s | Docker's namespace set to `k8s.io`, CRI on | `docker save`, `ctr images import` |
| `docker build`, then a pod | works | works | after an import |
| Second copy of an image | none | none | all of it |
| `docker ps` | lists every pod's containers | lists none | not tried |
| `docker images` | as always, and the cluster's images | 9 lines for 3 images: CRI adds `sha256:…` names | not tried |
| `docker image prune -a` with pods running | keeps what they use | deleted every image, those of running pods too. The next replica: `ErrImagePull` | not tried |

What an import costs, on the cloud VM:

| Image | Size, as Docker says | Time | Room on the disk |
|---|---:|---:|---:|
| `app` (nginx and one line) | 102 MB | 1.0 s | 97 MB |
| `node:24` | 1.63 GB | 13.9 s | 1,556 MB |

`imagePullPolicy`, through Docker, for an image that was just built and is in no registry:

| In the pod | What happens |
|---|---|
| `image: app`, no policy | `ErrImagePull`: without a tag Kubernetes takes `Always` |
| `image: app3:dev`, no policy | runs |
| `image: app`, `IfNotPresent` or `Never` | runs |

In the first seconds of a new node also the last row failed: kubelet said that the image
was not there, tried to pull it, and found it at the next try, seven seconds later. The
same was seen by hand with `Never` after dockerd and k3s had been started again. An image
that was built and used later was found at once. The cause was not found.

`docker inspect` of 29.10.1 tells a built image from a pulled one: `Identity` has `Build`
or `Pull`.

## In the guest

`environment.sh` gave k3s a root of its own (an overlay on the base image), its own mounts
and hostname, the VM's network, and Docker's process and cgroup namespaces. It
worked, with the new kernel:

- the node ready, CoreDNS and the volume provisioner running, pods from a local image;
- a Service by name from a pod, by its cluster address from a plain Docker container and
  from the VM, and by its `NodePort` on the VM's `127.0.0.1`;
- `kubectl logs` and `exec`, and a volume claim whose file was there after the VM had
  started again. `port-forward` was tried by hand only;
- secrets in pods, which kubelet mounts in its own mounts and dockerd has to see:
  `/var/lib/kubelet` is the one folder shared between the two;
- a new build under the same name after `kubectl rollout restart`;
- a network policy: the pod that may ask got its answer, the other was refused;
- a Docker container with a published port beside it;
- the VM started again with another address on `eth0`: the node kept its own, 10.41.0.1 on
  a `dummy` interface, the kubeconfig was byte for byte the same, and the pods came back;
- the clock set three hours ahead, as after a long freeze: k3s and its pods went on;
- a `LoadBalancer` service showed `localhost` once its status was written with
  `kubectl patch --subresource=status`. Without `servicelb` it stays `<pending>`.

What went wrong, or is in the way:

- **A VM killed during the very first start** left a certificate that k3s refuses
  (`client-ca.crt: data does not contain any valid RSA or ECDSA certificates`). It never
  started again until its folder was deleted. Seen once.
- **k3s leaves the cgroup it was started in** for one called `k3s` beside it. Killing only
  the first left it running. `environment.sh stop` was changed to kill both and to take
  away rules, links and mounts. That version did not run here, but in the box, below.
- After that failed stop 200 lines of the cluster's were in `iptables-save`, and `cni0` and
  `hidecore-k8s` were there. Docker's container still answered on its port.
- `gateway-api-crd`, a manifest of k3s's own, fails to apply at each start, with the
  components turned off that `environment.sh` turns off. Nothing else was seen to suffer.
- With a proxy in k3s's environment, `kubectl logs` goes through it to the node's address
  and fails, unless `NO_PROXY` has that address (seen by hand).

## In the box on Linux

`box/environment.sh` does what `environment.sh` does in the guest, as the user, without root. The node
got ready, CoreDNS and the volume provisioner ran, and a Service, a `NodePort` and `kubectl logs`
answered. The computer's kernel loaded the modules it needed by itself.

### The controller `cpuset`

| | What happened |
|---|---|
| As Debian 13 comes: `cpu memory pids` (Fedora 45: `cpu io memory pids`) | k3s ends after some 20 s: `failed to find cpuset cgroup (v2)`. Until then the node may still say `Ready`: that is its state from before |
| A made-up `cgroup.controllers`, bind-mounted | k3s's check passes, kubelet ends: `openat2 …/cgroup.controllers: invalid cross-device link`. The same with `cgroups-per-qos=false` |
| `Delegate=cpuset` in a file of the administrator's, and `daemon-reload` | Nothing for the session that is open |
| The same, and the computer started again | `cpuset cpu memory pids`: k3s runs. `io` is not needed |
| The same without a new start, `+cpuset` written from the root down to `user-1000.slice`, `systemctl --user daemon-reexec`, hideCore started again | The box has it, and k3s runs |

At the last, three services that ran in the session, one bound to a processor (`CPUAffinity=`), one with
`CPUQuota=` and `MemoryMax=`, kept their process and their processors, and went on writing. A second time
the controller was gone right after it had been written, and was back at the next login, by systemd
itself: `daemon-reexec` had come too early, and had to be done again. With the file removed the session
had the controller for some time, and lost it later.

Two files that both have a `Delegate=`, systemd 257 (`box/drop-ins.sh`):

| The other file | Read before ours | Read after ours |
|---|---|---|
| `Delegate=yes` | all five | all five |
| `Delegate=pids memory cpu` | those, and `cpuset` | those, and `cpuset` |
| `Delegate=no` | `cpuset` only | none |

### `dockerd` in k3s's cgroup

k3s started in a cgroup called `kubernetes`, a container of the user's (`mine`) beside it:

| | `kubernetes` | `kubernetes.scope` |
|---|---|---|
| `dockerd` and `containerd` after 15 s | in `/k3s` | in `/init`, where they were |
| Turned off with `cgroup.kill` | `dockerd` started anew, `mine` ended with 137 | `dockerd` the same process, `mine` went on |
| Frozen | `docker version`, `ps`, `images` and `run` hung | `docker run` and `docker ps` answered |

The cause is in k3s: it tells cri-dockerd to move Docker into `/k3s` (`runtime-cgroups`) unless its own
cgroup is a systemd scope (`CheckCgroups`, in `pkg/cgroups/cgroups_linux.go`), "which is not ideal and
causes dockerd to become unmanageable by systemd".

### Between cri-dockerd and Docker

`box/door.py` is a socket between the two. It answers a pull of an image that was not pulled from the
repository of its own name (`Identity.Pull`), and refuses a bind of a folder that is on the computer and
not shared:

- an image built four times under one tag, with pods that say `Always` and `Never` and with
  `kubectl rollout restart`: the next pod had the new one each time;
- `hostPath` of a folder that is not shared: `CreateContainerError`, with our words;
- the same with `type: Directory`: kubelet says that it does not exist.

### Turned off

Compared with an engine that had just started: three settings differ (`route_localnet` is 1, and
`nf_conntrack_tcp_timeout_close_wait` and `…_established` are 3,600 and 86,400), and some of the firewall's
tables are there, empty. The modules stay loaded. `br_netfilter` came with `xt_physdev` at the first
network policy that is for a pod. With no policy it was not loaded, and with
`--disable-network-policy` not with one either.

### The bridges of the computer

Debian 13, with a policy that lets one of two pods in, and the settings `bridge-nf-call-*tables`:

| The computer's | The box's | The pod that may | The other |
|---|---|---|---|
| on, as the module comes | on | in | kept out |
| off | on | in | kept out |
| off | off | in | in |

Then with `/etc/modprobe.d/hidecore.conf` there, each time after the module was taken out: loaded by
hand, by a firewall rule, by `systemd-modules-load` and by a rule in a new network namespace, the
computer's settings were off, and those of the new namespace on. On Fedora 45 with SELinux the same by
hand, by systemd, and by a rule in hideCore's box. Without the file they were on.

The whole of it on Debian 13, which was started anew before: `hidecore kubernetes on` had root write both
files by `pkexec`, or showed what to run as root where there is no `pkexec`. With a policy the module was
loaded, the computer's settings were off, one pod was let in and the other refused.
`hidecore kubernetes off --delete` took both files away again.

## A first start that is cut short

k3s killed (`cgroup.kill`) 0.5, 2, 5, 9, 14, 20 and 30 s after its very first start: seven times out of
seven the next start was good, and a new pod ran.

With the power cut, which is QEMU killed with `kill -9`:

| After | Files of size 0 | The next start |
|---|---|---|
| 6 s | keys, certificates, kubeconfigs | k3s ends: `client-ca.crt: data does not contain any valid RSA or ECDSA certificates` |
| 10 s | the same | the same |
| 15 s | the token, keys, kubeconfigs | the API did not answer in some six minutes |
| 25 s | keys, certificates, kubeconfigs | as after 6 s |
| 45 s | manifests | good |

With the cluster's folder synced (`sync -f`, 0.03 s) once the API answered, a mark written after it, and
the power cut at once: good, twice out of twice. The same without the sync: good, once out of once.

With hideCore, which marks a first start that is done and else begins again, and the power cut 4, 15
and 40 s after k3s first began: `hidecore kubernetes on` was good three times out of three, with a new
pod that ran.

## Power lost while it writes

Config maps of 4 KB, one after the other, each noted once it was accepted. Then the power cut:

| Round | Accepted | Lost | Which |
|---|---:|---:|---|
| 1 | 175 | 61 | the last 61 |
| 2 | 155 | 8 | the last 8 |
| 3 | 228 | 38 | the last 38 |
| 4 | 275 | 4 | the last 4 |

k3s started each time, the node got ready, the system's pods came back, and a new pod ran. Pods without a
controller were left as `Error` or `ContainerStatusUnknown`, as Kubernetes does.

With `--datastore-endpoint` naming the same file and `_synchronous=FULL` in place of kine's `NORMAL`, all
its other options as they are by default:

| Round | Accepted | Lost |
|---|---:|---:|
| 1 | 0: the power was cut before the API answered | |
| 2 | 181 | 0 |
| 3 | not read: the trial's script looked before k3s ran | |
| 4 | 42 | 0 |
| 5 | 254 | 0 |

k3s then makes no folder for the database: `server/db` has to be there before.

What it costs, on the cloud VM, whose disk takes 0.16 ms for an `fsync` of 4 KB. 300 config maps of 3 KB, one after
the other through the API, and a minute with nothing of the user's in the cluster:

| | A write, median | 95 of 100 below | `fsync` in the idle minute | Written in it | k3s's processor time |
|---|---:|---:|---:|---:|---:|
| `NORMAL`, three times | 3.3, 3.6 and 3.7 ms | 4.3, 7.1 and 8.4 ms | none (looked at once) | 1.7 MB | 4.1 to 4.2% |
| `FULL`, once | 4.2 ms | 5.1 ms | 32 | 1.9 MB | 4.2% |

So it is one `fsync` for each write, and what that takes is the disk's. No Mac and no hard disk was measured.

The same writes, and the computer asleep in the middle of them: QEMU stopped for five minutes, and the
clock set right after it. 152 had been accepted before, the writing went on by itself, and all 400
that were accepted by the end were there. The node was `Ready` and a new pod ran.

## What it costs

On the cloud VM, two system pods and nothing else in the cluster, over 45 s, in percent
of one processor:

| | k3s | dockerd | containerd | k3s's own memory | All of k3s's RSS |
|---|---:|---:|---:|---:|---:|
| As `through-docker.sh` | 4.5% | 2.0% | 1.9% | 275 MB | 451 MB |
| No leader election, no network policies, node status and housekeeping once a minute | 4.6% | 2.2% | 2.0% | 270 MB | 446 MB |
| The same, `GOMEMLIMIT=200MiB GOGC=50` | 7.8% | 2.3% | 2.1% | 195 MB | 373 MB |

An earlier window of 45 s said 5.2%, 3.8% and 3.6%, with 330 MB. k3s with a containerd of its own was
not measured: that run failed by a mistake in how it was called.

The next day, on the same kind of VM, 120 s after a minute of rest. The times are those of a cloud
machine, and count against each other only:

| | k3s | dockerd | containerd | All, with the system's pods |
|---|---:|---:|---:|---:|
| Docker without a cluster | | | | 0.1% |
| As it comes | 6.7–7.1% | 3.2–3.5% | 3.0–3.2% | 13.3–14.3% |
| kubelet's clocks slower, those that can be set | 5.2% | 2.6% | 2.5% | 10.7% |
| k3s without its kubelet (`--disable-agent`) | 4.5% | | | 5.0% |
| Answers from memory (`by-hand/memory.py`) | 5.7% | 0.2%, both | | 6.4% |
| The same, clocks slower | 5.0% | 0.2%, both | | 6.1% |
| The same, `GOMAXPROCS=2` | 4.6% | 0.2%, both | | 5.3% |
| The same, `GOMAXPROCS=1` | 3.8% | 0.2%, both | | 4.5% |
| Frozen | 0 | 0 | 0.1% | 0.1% |

Of 248 requests a minute to Docker 203 were `GET /containers/json`: kubelet's list of what changed, every
second, and its housekeeping, every two. Neither can be set. With `memory.py` 223 a minute were answered
without Docker. A pod still ran after 0.8 s, and a killed container was noticed after 1.5 s.

k3s's own memory was 274 to 300 MB, and 444 to 475 MB with the pages of its program.

### Frozen and woken

k3s stopped and the system's pods paused, on the cloud VM, with answers from memory and `GOMAXPROCS=1`:

| Frozen for | `kubectl` answered after | A new pod ran after |
|---|---:|---:|
| 60 s, kubelet's clocks slower | 0.3 s | 1.4 s |
| 600 s, the same | 0.8 s | 61 s |
| 900 s, k3s's own clocks, two pods of a user's in it | 0.7 s | 1.6 s |
| 900 s, the same, `node-monitor-grace-period` of a year | 0.8 s | 1.6 s |

The 61 s are from the node telling its state once a minute only: it stays `NotReady` until then. No pod was
replaced or started again in any of them. In the box, with `cgroup.freeze` for 120 s (`box/freeze.sh`), k3s
and the pods used no processor time at all, `docker run` worked beside them, and `kubectl` answered after
9.3 s, on the emulated computer.

### A disk that is nearly full

The disk 98% full, and two images that were built and no container used, after ten minutes:

| kubelet | The images | The node |
|---|---|---|
| As it comes | both deleted | `DiskPressure` |
| `image-gc-high-threshold=100`, `eviction-hard=memory.available<50Mi` | both there | well |

In the guest the cgroup `k3s` held 163 to 192 MB, of which 141 to 165 MB its own, and all
pods together about 170 MB, of which 23 to 27 MB their own. What the VM gets back
when the cluster is turned off is not known: the stop had failed.

| Time, cloud VM | |
|---|---|
| k3s started again, its images and state there, until the API and the node are ready | 2.9–3.1 s, three times |
| First start until the node is ready, a kernel being compiled beside it | about 6 s, once |

| Room | To download | On the disk |
|---|---:|---:|
| k3s's image | 93 MB | 272 MB of files |
| CoreDNS, volume provisioner, pause | 40 MB | 178 MB, with what was downloaded |
| The cluster's state, small and new | | 8.5 MB |

## Turned on and off by hideCore

What was written into hideCore after these trials, in the box on Debian 13, on an emulated processor.
`kubernetes on` for the first time took some three minutes there, most of it the two downloads, and 75 s
with k3s there already. `scripts/check-kubernetes-gone.sh` compares what is there before the first time
with what is there afterwards. Turned off after pods, a volume, a service and a policy, two things were
left beside the cluster itself: `kubectl`'s cache in `~/.kube`, and tables of the firewall with nothing
in them. The cache now goes with a folder that hideCore made. After deleting the cluster the rest was
gone too, images and all.

## kubectl and the kubeconfig

- `kubectl` 1.37.4 is 63.3 MB for macOS on Intel, 59.7 MB on Apple silicon and 62.0 MB for
  Linux on x86_64. It is inside k3s too, for Linux.
- `kubectl config set-…` and `delete-…` on a file with another cluster: that one stayed,
  `current-context` too, and a symlink stayed one. Lost were the comments and a field that
  kubectl does not know. A file of mode 0644 stayed so, with our private key in it.
- k3s's client certificate is valid for a year.

## Again

By hand, `S` is a folder with `k3s/root` (the files of k3s's image). The scripts there are
those that ran, with the folder's path replaced by `$S`; `shared-containerd.toml` needs the
path itself. In the guest:

```bash
docs/spikes/kubernetes/guest.sh KERNEL BASE_IMG KIT_DIR WORK_DIR   # as root
docs/spikes/kubernetes/guest.sh sh 'docker load -i /run/kit/images.tar'
docs/spikes/kubernetes/guest.sh sh 'setsid sh /run/kit/environment.sh start >/run/k3s.log 2>&1 </dev/null &'
```

In the box, on a computer that runs hideCore, as its user, with the files of `box/` in `~/kit`, k3s's in
`~/kit/k3s`, and the paths in the scripts, which are those of a user `ana` with the ID 1000, changed:

```bash
sudo sh ~/kit/cpuset.sh 1000 && systemctl --user daemon-reexec && hidecore restart
bash ~/kit/start.sh
~/kit/kc.sh get pods -A
~/kit/off.sh
```

`KIT_DIR` has `k3s/bin`, a static `docker`, `images.tar`, `rules.sh` and the files of
`kit/`. The shell on port 2323 has no password: it is for a trial on the loopback.
