# Ports and names

## Publish a port

```bash
docker run -d -p 8080:80 nginx
```

It answers at `http://localhost:8080`, only on this computer. TCP and UDP both work.

The services of [Kubernetes](kubernetes.md#reach-it-on-a-port) can have ports here too.

To let the rest of your network in, say so:

```bash
docker run -d -p 0.0.0.0:8080:80 nginx
```

## When a port is taken

If another program has the port, the container starts, and the port shows as *taken* in the app.
`hidecore status` says the same. As soon as the other program lets it go, it opens here.

On Linux your user cannot have ports below 1024 unless the computer allows it. This allows them from 80
until the next restart:

```bash
sudo sysctl net.ipv4.ip_unprivileged_port_start=80
```

## Names

Each container with a web page has a name, and needs no published port. Two projects can both use
port 3000.

| Name | Leads to |
| --- | --- |
| `http://hello.hidecore.localhost` | the container `hello` |
| `http://web.shop.hidecore.localhost` | the service `web` of the project `shop` |
| `http://shop.hidecore.localhost` | the project `shop`, if one service has pages. With several, a page to choose from |
| `http://ubuntu.hidecore.localhost` | the [Linux machine](machines.md) `ubuntu` |
| `http://web.default.k8s.hidecore.localhost` | the [Kubernetes](kubernetes.md#open-it-in-the-browser) service `web` in the namespace `default` |
| `http://hidecore.localhost` | the list of all that has a name now |

A `_` or a dot in a container's name is a `-` here.

On Linux they are on port 7080, as in `http://shop.hidecore.localhost:7080`, unless the computer lets you
have port 80. On a Mac and on Windows they are there only if another program has port 80. The app
always shows the address that works.

### Say which port has the pages

hideCore looks at the ports that the image exposes or that you publish. It takes 80, then 8080, then the
only one. If it cannot tell, the page at that name lists the ports, each with an address of its own, such
as `http://9001.minio.hidecore.localhost`.

You can say it yourself with a label:

```yaml
services:
  web:
    build: .
    labels:
      hidecore.http.port: 3000
```

`hidecore.http.port: none` gives a container no name.

### Where the names work

- **Chrome, Edge and Firefox:** everywhere.
- **Safari:** not before macOS 26. It asks the system, which does not know such names there.
- **`curl`:** everywhere, in its current versions.
- **Other programs** ask the system. A Linux with systemd-resolved knows the names, and macOS does not
  before version 26.
- **Inside a container** they do not work. There, call a service by its name, as in `http://api:3000`.

Only this computer reaches them. Databases have no names of this kind: publish their port.

### Turn them off

Settings, **Network**, has a switch for **Domains**.

## See also

[Local HTTPS](https.md) puts the same names on `https://`.
