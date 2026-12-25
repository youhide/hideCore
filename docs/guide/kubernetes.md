# Kubernetes

hideCore can run a Kubernetes cluster of one node on the same Docker as your containers. An image that you
just built runs in a pod, with no registry in between. Until you turn it on, nothing of it is on your
computer.

## Turn it on

In the app: **Settings**, **Kubernetes**. It says first what it downloads and what it takes, and then shows each
step. *Pods* and *Services* are in the sidebar from then on. In a terminal:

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

A pod can have a folder of your computer's (`hostPath`) if [containers can have it](files.md). One that does not
exist yet is made, as with `docker run -v`. If containers cannot have it, `kubectl describe pod` says why.

## Open it in the browser

Give the deployment a service. If its program listens on port 3000:

```bash
kubectl expose deployment app --port 80 --target-port 3000
```

Its pages are at `http://app.default.k8s.hidecore.localhost`: every service of yours has a name, made of its own
and its namespace, with nothing to forward or publish. *Services* in the app shows the address and opens it.

- **Which port:** the one called `http` or `web`, or else 80, then 8080, then the only one. If hideCore
  cannot tell, the page at that name lists the ports, each with an address of its own. To say it yourself:

  ```bash
  kubectl label service app hidecore.http.port=9090
  ```

  With `none` in place of the number the service has no name.
- **While Kubernetes starts,** the page says so, and goes on to the service by itself once it is on. If no
  pod of the service is ready yet, it says that: load it again a moment later.
- **Which have none:** Kubernetes' own services and those of the type `ExternalName`. A service without an
  address in the cluster (`clusterIP: None`) gets a page that says why it cannot be opened. Databases, and
  services that speak only TLS themselves, have no pages: give them a port, as below.

They are names as those of containers: [Names](ports.md#names) says which port they are on, where they work and
how to turn them off, and [Local HTTPS](https.md) puts them on `https://`.

## Reach it on a port

For a database, or a program that wants a port and no name, make the service a load balancer:

```bash
kubectl expose deployment db --type LoadBalancer --port 5432
```

It answers at `localhost:5432`. A service of the type `NodePort` answers at `localhost` too, on the port
that Kubernetes picked for it. Both are only on this computer: nothing in the cluster is opened to your network.

If something else has the port, *Services* and `hidecore kubernetes status` say so, and `kubectl get svc` shows the
load balancer as `<pending>`. It opens as soon as the port is free. On Linux, see
[ports below 1024](ports.md#when-a-port-is-taken).

For any other service, its page in the app has the `kubectl port-forward` command ready to copy.

## See how it is

*Pods* shows what runs: the containers of each pod, their logs and a shell in them. You can delete a pod
there. *Services* shows where each service answers, and opens it in the browser. *Containers* leaves the pods'
containers out, and *Activity* counts them. In a terminal:

```bash
hidecore kubernetes status
```

It says whether it is on, how many pods of yours run, where the services answer, and how much room it takes on the
disk. The pods' containers are in `docker ps` too: leave them to Kubernetes.

While pods of yours run, the cluster takes some memory and processor time of its own, and hideCore does not go to
sleep.

With nothing of yours in it, the cluster pauses after five minutes, and takes no processor time. `hidecore
kubernetes status` then says "paused until it is used". Any `kubectl` command has it go on, and so do the pages
Pods and Services. If nothing else runs either, hideCore goes to sleep as it does without Kubernetes, and gives the
memory back. The next command wakes both, which takes longer: `kubectl` may say "TLS handshake timeout" meanwhile, and
tries again by itself.

- **What keeps it awake:** a pod, and anything that makes pods, also a CronJob that is not due, a job that is done and
  a deployment with no replicas. So does a connection that stays open, such as `kubectl get pods --watch`.
- **How long it waits** is `after` under [When nothing uses it](settings.md#when-nothing-uses-it).
  **Keep running** there keeps the cluster going too.

## Turn it off

In **Settings**, **Kubernetes**, or in a terminal:

```bash
hidecore kubernetes off
```

Its pods stop, and nothing of it runs. The cluster is kept, with its volumes, and is there again when you turn
it on. Your `~/.kube/config` is as it was before.

## Delete the cluster

The app offers it where you turn Kubernetes off. In a terminal:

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
