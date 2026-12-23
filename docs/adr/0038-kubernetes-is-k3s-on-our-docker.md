# 0038. Kubernetes is k3s on our Docker, off until asked for

- **Status:** Proposed. The trials were stopped before the end: what they showed and what
  is open are kept apart below.
- **Date:** 2026-12-23

## Context

The roadmap has Kubernetes in its backlog, and Pods and Services as pages of the app. The
owner decided what it is to be: k3s as an environment of its own
([ADR 0005](0005-one-vm-many-environments.md)), off until the user asks, costing nothing
while it is off, and running the images of our Docker without a registry. Who has just run
`docker build -t app .` should be able to run `app` in a pod.

The latest k3s, v1.37.4+k3s1, was tried by hand on a cloud VM and in the guest's own base
image in QEMU, x86_64 both. The conditions, numbers and scripts are in
[the spike](../spikes/kubernetes.md). No product code was written.

## What the trials decide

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
depend on (its last release is of November 2026, and k3s keeps a fork), and `docker ps`
lists the pods' containers. They have labels (`io.kubernetes.pod.name` and others) by which
the app can tell them apart.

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
| Network | The VM's, as Docker's is | |

This worked in the guest. To turn it off takes more than ending k3s: its containers stay,
and so do its cgroup `k3s`, its firewall rules, its network links and its mounts.

### 3. The node has an address of its own

A `dummy` interface with a fixed private address, given to k3s as the node's. The VM was
started again with another address on `eth0`: the cluster came back, and the kubeconfig had
not changed. Which address, and how a clash with the user's networks is found, is open.

### 4. The kernel gets fifteen options

They are in [`kernel.config`](../spikes/kubernetes/kernel.config). k3s's own check asks for
four of them. The rest are for IPv6, session affinity and network policies, and two of
those the check does not name. Without them, the kernel refused even a rule with a
comment. They add 73,728 bytes (1.1%) to the x86_64 kernel, for everyone, since it has no
modules.

### 5. What is left out of k3s

`traefik`, `servicelb`, `metrics-server`, the cloud controller and the Helm controller were
off in all trials, and nothing that was tried missed them. CoreDNS, the volume provisioner
and network policies stay.

Ports have what they need: from the VM, where the agent is, a `NodePort` answers on
`127.0.0.1` and a Service on its cluster address, and a `LoadBalancer` service shows
`localhost` once somebody writes that in its status. That the agent does so, and the daemon
listens on the service's port, is the proposal in place of `servicelb`. It was tried with
`kubectl`, not with code.

## What is proposed, and was not tried

- **k3s comes from its own image, by digest,** when the cluster is turned on, by the way
  that machines' images come ([ADR 0023](0023-linux-machines.md), 2): 93 MB. So nothing of
  it is in the app, and nothing is on the disk before.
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
- **The VM stays up while the cluster is on.** The user turned it on, and turns it off. Of
  itself that is what happens: the agent counts every container that runs, and pods are
  containers.
- **macOS first,** because only the VM's guest was tried.
- **The app:** a switch in Settings, and the pages Pods and Services once it is on. Pods'
  containers are left out of Containers. Turning off keeps the cluster; deleting it
  takes its state and its volumes, says so before, and leaves Docker's images.

## What it needs of the rest

As far as is known now:

- **Guest protocol:** turn on, off and delete, with progress for the download; the
  cluster's state in the feed; its services with their ports; the kubeconfig's contents; a
  stream to a service's address.
- **`config.toml`:** whether it is on, and the port of its API on the host.
- **Agent:** `/var/lib/kubelet` and k3s's folder in the docker environment; pods left out of
  `ports.rs`' names.
- **App:** the two pages and the switch.
- **Kernel:** the options above, in `guest/kernel/hidecore.config`.

## Open

1. **`image: app` without a tag or a policy does not run.** Kubernetes takes that as
   `Always` and asks a registry. `app:dev`, or `IfNotPresent`, does run. The owner's
   sentence above is so not yet true. Docker knows which images were built here
   (`Identity` in `docker inspect`), so something between cri-dockerd and dockerd could
   answer for those. Nothing of the kind was tried.
2. **In the first seconds of a new node, a local image was not found,** and was at the next
   try. The cause is not known.
3. **Idle is not idle.** With two system pods, k3s, `dockerd` and `containerd` together
   used 8 to 13% of one processor of a cloud VM, and k3s 270 to 330 MB of its own. Four
   settings changed nothing, and a memory limit cost more processor. Not measured: Docker
   without a cluster, k3s with its own containerd, any Mac.
4. **Turning it off.** The clean-up is written and never ran, so what comes back is not
   known.
5. **A VM that dies during the first start** left a cluster that never started again. The
   first start has to be finished or begun anew.
6. **Whether the VM may stop with a cluster on,** and start again on a request. It came
   back from a restart and from a clock three hours ahead. A real freeze was not tried.
7. **Linux.** Nothing was tried in the box ([ADR 0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md)).
   Known from there: a user's services get cpu, memory and pids, and no other controllers.
8. **arm64:** neither the kernel's options nor k3s were run on it.
9. **The kernel's boot time** with the options.
10. **Licenses.** k3s and cri-dockerd are Apache-2.0. The other modules in k3s's program,
    and the programs beside it in its image, were not checked.
11. **Ingress on port 80** beside our names, `hostPath` volumes on the host's folders, and
    images for the other architecture in pods.
12. **`gateway-api-crd`,** a manifest of k3s's own, fails to apply at each start.

## In which order

Not to be settled before 1, 3 and 4 above are answered. As it looks now, each step usable:

1. The kernel's options; on, off and delete from the command line, with the kubeconfig.
2. Images without a tag.
3. Services on the host's ports, and by name.
4. The app's pages.
5. Linux, if a trial there says that it can be.
