# Kubernetes: k3s with our Docker

The trials behind [ADR 0038](../adr/0038-kubernetes-is-k3s-on-our-docker.md), of
2026-12-23. They were stopped before the end, for another subject to go first: the ADR
says what is open. The scripts are in [`kubernetes/`](kubernetes/).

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
- Nothing ran on arm64, on a Mac or in the box on Linux.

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
| With `kubernetes/kernel.config` | all 16 | none |

| Built here, x86_64 | Before | With the options | More |
|---|---:|---:|---:|
| `bzImage` | 6,931,456 B | 7,005,184 B | 73,728 B (1.1%) |
| Code (`text` of `vmlinux`) | 12,063,761 B | 12,192,145 B | 128,384 B |

What it adds to the boot was not measured.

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
  away rules, links and mounts, and **that version did not get to run**.
- After that failed stop 200 lines of the cluster's were in `iptables-save`, and `cni0` and
  `hidecore-k8s` were there. Docker's container still answered on its port.
- `gateway-api-crd`, a manifest of k3s's own, fails to apply at each start, with the
  components turned off that `environment.sh` turns off. Nothing else was seen to suffer.
- With a proxy in k3s's environment, `kubectl logs` goes through it to the node's address
  and fails, unless `NO_PROXY` has that address (seen by hand).

## What it costs

On the cloud VM, two system pods and nothing else in the cluster, over 45 s, in percent
of one processor:

| | k3s | dockerd | containerd | k3s's own memory | All of k3s's RSS |
|---|---:|---:|---:|---:|---:|
| As `through-docker.sh` | 4.5% | 2.0% | 1.9% | 275 MB | 451 MB |
| No leader election, no network policies, node status and housekeeping once a minute | 4.6% | 2.2% | 2.0% | 270 MB | 446 MB |
| The same, `GOMEMLIMIT=200MiB GOGC=50` | 7.8% | 2.3% | 2.1% | 195 MB | 373 MB |

An earlier window of 45 s said 5.2%, 3.8% and 3.6%, with 330 MB. What `dockerd` and
`containerd` use without a cluster was not measured, nor k3s with a containerd of its own:
that run failed by a mistake in how it was called.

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

`KIT_DIR` has `k3s/bin`, a static `docker`, `images.tar`, `rules.sh` and the files of
`kit/`. The shell on port 2323 has no password: it is for a trial on the loopback.
