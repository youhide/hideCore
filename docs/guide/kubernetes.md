# Kubernetes

hideCore can run a Kubernetes cluster of one node on the same Docker as your containers. An image that you
just built runs in a pod, with no registry in between. Until you turn it on, nothing of it is on your
computer.

## Turn it on

```bash
hidecore kubernetes on
```

The first time downloads [k3s](https://k3s.io), a small Kubernetes, and `kubectl` if you have none: about
150 MB. From then on the cluster starts whenever hideCore's engine does, until you turn it off.

```bash
kubectl get pods -A
```

The cluster is in your `~/.kube/config` under the name `hidecore`. If another cluster is the current one
there, it stays so, and `kubectl --context hidecore` asks this one. There is a file with nothing but this
cluster too: `~/.hidecore/kubeconfig`.

### The first time on Linux

Kubernetes has to tell its containers which processors they may use, and most Linux systems do not let your
services do that. hideCore says what it would change, two small files, and asks for your password, once. Then it starts
again, **which stops the containers that run**. Where it cannot ask, as over `ssh` to a server, it shows
the commands to run as root. After them, turn it on again.

## Run an image that you built

```bash
docker build -t app .
kubectl create deployment app --image app
```

Build it again under the same name, and `kubectl rollout restart deployment app` runs the new one. An image
that is not on your computer comes from its registry, as anywhere.

A pod can have a folder of your computer's (`hostPath`) if [containers can have it](files.md). If not,
`kubectl describe pod` says why.

## See how it is

```bash
hidecore kubernetes status
```

It says whether it is on, how many pods of yours run, and how much room it takes on the disk. The pods'
containers are in `docker ps` too: leave them to Kubernetes.

While it is on it takes some memory and processor time, also with no pods of yours, and hideCore does not go
to sleep. Turn it off when you do not need it.

## Turn it off

```bash
hidecore kubernetes off
```

Its pods stop, and nothing of it runs. The cluster is kept, with its volumes, and is there again when you turn
it on. Your `~/.kube/config` is as it was before.

## Delete the cluster

```bash
hidecore kubernetes off --delete
```

It says what goes and how large it is, and asks first. This cannot be undone: everything in the cluster goes,
with its volumes, and so do k3s, the images that it brought, and the `kubectl` that hideCore fetched. Your own
images, containers and volumes in Docker stay.

`hidecore kubernetes delete` does the same for a cluster that is off already. On Linux it offers to take back the
files that the first time asked your password for. The kernel modules that Kubernetes loaded stay until the
computer starts again.

## Good to know

- To choose the port of its API, write it in `~/.config/hidecore/config.toml` and start hideCore again.
  Without that it is 6443, or the next one that is free:

  ```toml
  [kubernetes]
  port = 6500
  ```

- The cluster uses the addresses `10.41.0.1`, `10.42.0.0/16` and `10.43.0.0/16`. If your network or VPN has
  some of these, pods do not reach those there.
- On Linux, the first network policy (`NetworkPolicy`) makes the computer's kernel load `br_netfilter`. One of the
  files that the first time writes has the computer's own network bridges, such as those of virtual machines, stay
  as they were. If hideCore did not ask for your password, there is no such file: what goes over those bridges then
  goes through the computer's firewall too, until it starts again.
- There is no Ingress controller and no metrics server. Install what you need.
- What a cluster runs comes from k3s's makers, on Docker Hub, and `kubectl` from the Kubernetes project. Each is
  under its own open-source licenses.
