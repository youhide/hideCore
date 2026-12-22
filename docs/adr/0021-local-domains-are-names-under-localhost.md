# 0021. Local domains are names under `.localhost`, routed by the daemon

- **Status:** Accepted. What the list at the end says is still to be checked on a
  Mac.
- **Date:** 2026-12-22

## Context

A project's web pages should open by name, without `-p` and without two
projects fighting over port 3000. The roadmap says `<container>.hide.local` and
`<project>.hide.local`. `hidecored` is never root, and the privileged helper
that ADR [0006](0006-per-user-daemon-and-helper.md) allows does not exist yet.

**`.local` is not ours to answer.** It belongs to multicast DNS: a query for a
name that ends in it must go to the multicast address
([RFC 6762](https://www.rfc-editor.org/rfc/rfc6762#section-3)), and another
mechanism may only be asked besides.

| | `hide.local` through a resolver of ours | `*.localhost` |
|---|---|---|
| macOS 26 | A file in `/etc/resolver`, written by root. mDNS has a claim to the name too, and waits for it are reported. | The system answers with the loopback ([WebKit bug 160504](https://bugs.webkit.org/show_bug.cgi?id=160504)). |
| macOS 13–15 | The same. | Chrome, Edge, Firefox and `curl` answer by themselves; Safari and the system's resolver do not. |
| Linux | systemd-resolved sends it to mDNS, unless a routing domain is set up. | [systemd-resolved](https://www.freedesktop.org/software/systemd/man/latest/systemd-resolved.service.html) answers. Without it, browsers and `curl` do, and libc does not. |
| Windows | A name resolution rule, written by an administrator. mDNS is built in too. | Browsers answer; other programs do not. |

Any other suffix of our own needs the same file and the same root. `.test` and
`.internal` are reserved for such uses, but since macOS 26 there are
[reports](https://gist.github.com/adamamyl/81b78eced40feae50eae7c4f3bec1f5a) of
resolver files being ignored for names outside the public root. They are
disputed: for others the files work. We would depend on it in silence.

`.localhost` is reserved for the loopback, for users to name things in as they
like ([RFC 6761](https://www.rfc-editor.org/rfc/rfc6761#section-6.3)). A page there
may be a [secure context](https://www.w3.org/TR/secure-contexts/) without HTTPS, and Vite and Django's development servers accept it as a host without
being told.

## Decision

### Names

1. **The suffix is `hidecore.localhost`.** The product's name in it keeps us
   away from names a project already gives itself, such as a proxy's
   `app.localhost`. `hide` alone is short, and a word that others may use.

   | Name | Leads to |
   |---|---|
   | `shop.hidecore.localhost` | the Compose project `shop`: its web service |
   | `api.shop.hidecore.localhost` | the service `api` of `shop` |
   | `cache.hidecore.localhost` | the container `cache` |
   | `ubuntu.hidecore.localhost` | the Linux machine `ubuntu` ([ADR 0023](0023-linux-machines.md)) |

   **A service is always under its project**, so the `web` of two projects are
   two names. There is no `web.hidecore.localhost`, unless a container is called
   `web`.
   **An image cannot put itself in a project.** What is run from it has its labels, so
   one from anywhere could take the name of a project here with `docker run` alone,
   and did when it was tried. The project counts only if Compose or the user gave
   it to the container: if the label, or Compose's `config-hash`, is not the same as
   the image's.
2. Names are compared in lower case, with `_` and `.` as `-`: Docker allows what
   a host name does not. If two still are the same, a project comes before a
   container, then the older before the newer, and the app says which one has
   it. Machines come after containers, and a new one cannot have a name that is
   taken. Of a service with replicas, the first that runs answers; each has its
   container's name too.

### Who answers

3. **Nobody runs a DNS server.** The system or the program answers with the
   loopback, always, whether the VM runs or not. A query never reaches us, so it
   cannot wake anything.
4. **The daemon listens on port 80 of the loopback and routes by the name.** It
   reads the head of a connection's first request, finds the container by
   `Host`, and from there passes bytes both ways, that head included and
   unchanged. WebSockets and streams work because nobody looks at them. The
   daemon stays the byte pipe it is for Docker
   ([ADR 0003](0003-moby-in-the-guest.md)). HTTP only: a database has no `Host`,
   and is still reached by a published port.
5. **A published port 80 keeps working.** The daemon owns that listener already:
   what is not a request for our suffix goes to the container that published it,
   or else to a Linux machine that listens on it, with the bytes that were read. A client that waits for the server to speak
   first is passed on after a moment.
6. **If port 80 cannot be had,** because another program has it or the system
   refuses, the daemon uses a high port that can be set, and the app shows
   addresses with it. The names are the same.

### Which port

7. No `-p` is needed: the agent connects to the container's own address, from
   inside the VM. The port is the first that applies:
   1. the label `hidecore.http.port`, on the service or the container; `none`
      gives it no name;
   2. of the TCP ports that it exposes (the image's `EXPOSE`, `expose:`) or
      publishes, without those of well-known databases, queues, mail, SSH and
      TLS: port 80, then 8080, then the only one.

   **Otherwise nothing is guessed.** The answer is a page that names the ports,
   each with an address of its own that has the port in front:
   `9001.minio.hidecore.localhost`. One that exposes nothing gets a page that says
   to add `expose:` or the label. We do not try ports to see what speaks HTTP:
   it leaves errors in the logs of what does not.
8. A project's own name leads to the only service with the label, or else to the
   only one with a web port. With several, it is a page with links to them.
9. The rule is one function without I/O in `hidecore-core`. The daemon routes by
   it and the app shows addresses by it, so they cannot disagree. The agent's
   feed of running containers grows what it needs: name, project, service,
   ports and the label.

### The VM asleep

10. **A request is use,** as a connection to a published port is: it resumes a
    frozen VM and counts while it is open.
11. **A request boots a stopped VM only if that can help.** The VM stops by
    itself only when no container runs, so booting it starts none, and a tab
    left open that keeps trying to connect again would wake it for ever. The
    daemon remembers what ran, and with which restart policy, when the VM went
    down. For what would come back it boots, and waits for the container. For
    the rest it answers at once, with a page that says it is stopped. A daemon
    that has just started knows nothing yet, and boots once.

### What needs root

12. **Nothing, on macOS 26.** The helper is not built for this.
13. **On macOS 13 to 15,** the names do not work in Safari and in programs that
    ask the system. The least that fixes it is one file with fixed text,
    `/etc/resolver/localhost`, which names a port of the daemon that answers
    loopback to everything. When a helper exists, that is two operations
    without arguments: write it and remove it. Until then the documentation has
    the command. The same holds for Windows and a Linux without
    systemd-resolved, each with its own file or rule.
14. **Port 80 on macOS** is open to every user, but only on the address of all
    interfaces, not on `127.0.0.1` alone. So the daemon listens there with the
    socket bound to the loopback interface, and closes any connection that did
    not arrive on a loopback address. If the first cannot be had, point 6
    applies: we do not listen on the network. On Linux it takes a capability
    or a `sysctl` that the package sets.

### HTTPS

15. **Not in the first version:** the secure context removes most of the need.
    What it limits here:
    - The daemon would end TLS on 443 and pass HTTP on, choosing by the name in
      the handshake. The container's side stays the same.
    - **A certificate for each name, not a wildcard.** `*.hidecore.localhost` does
      not cover `api.shop.hidecore.localhost`. And over HTTP/2 a browser may
      [reuse a connection](https://www.rfc-editor.org/rfc/rfc9113#section-9.1.1)
      for every name its certificate covers, which breaks routing by
      connection. At first it would offer HTTP/1.1 only.
    - The CA would be made on each machine, limited to `.hidecore.localhost` by a
      name constraint, so that its key is worth nothing elsewhere.
      [ADR 0027](0027-local-https-is-asked-for-and-limited-to-our-names.md) proposes how;
      a constraint of names alone is not enough.

## Alternatives considered

- **`hide.local` with a resolver file:** the owner's first name for it. It can
  work on a Mac, with root, beside mDNS and against its rules.
- **`hide.test` or `hide.internal`:** correct names, with the same file and
  root, and the doubt about macOS 26. Browsers do not see a secure context, so
  HTTPS would come first.
- **A public domain that answers `127.0.0.1`:** no root, but it needs the
  network, routers with rebinding protection drop such answers, and the names
  of the user's projects leave the machine.
- **`/etc/hosts`:** root for every container that starts.
- **`<project>.localhost`, without `hidecore`:** shorter, and each project would be
  a site of its own to the browser. But it takes the names that projects give
  themselves.
- **An address for each container, with a route from the Mac:** every protocol
  and port by name. It needs root for the route and for names, and is the
  roadmap's next item, apart from this. Its names cannot be these, which always
  are the loopback.
- **A proxy in a container:** it would show in `docker ps` and take port 80 in
  the VM. It could not answer while the VM is stopped.

## Consequences

- Names work in browsers on every system without a password, except in Safari
  before macOS 26.
- **Names are for the host.** Inside a container `.localhost` is that container:
  a server there that calls another uses the service's name, as always.
- **A web port that was not published can now be reached** by every program and
  user of this machine, and by pages in its browser, as `localhost` ports are.
  Other machines cannot. The label `none` takes a container out, and
  `domains.enabled = false` all of them. It starts on.
- All names share one site for the browser: a cookie set for `hidecore.localhost`
  would reach every project. One without a domain does not leave its name.
- Linux machines have web pages by name this way. `ssh ubuntu` cannot,
  since SSH does not send a name: that is for an SSH configuration.
- ADR 0006 no longer needs the helper for domains, only for the Docker socket's
  link and for routes.

## What was checked, and what is open

- Linux (glibc 2.39, no systemd-resolved): Chromium and `curl` open
  `web.shop.hidecore.localhost`, Chromium as a secure context; `getaddrinfo` and
  Node do not find it.
- macOS 15.7 on Intel, as the user, ports 80 and 443: `127.0.0.1` and `::1` are
  denied; `0.0.0.0` and `::` are allowed, also bound to the loopback interface,
  and then answer on `127.0.0.1` and `::1`.
- In the VM on that Mac: two projects with a `web` on the same port, the label,
  the page of what runs; port 80 shared with a container, for the loopback and
  for every interface, where the names do not answer on the Mac's network
  address; a server that speaks first; a WebSocket, which hears an edit made on
  the Mac 38 ms later. A client that keeps asking for a stopped project does not
  keep the VM up nor boot it again, and one asking for a container with
  `restart: unless-stopped` boots it.
- Open: macOS 26, where Safari, Node and `ping` should find the names, and
  Safari should see a secure context.
- Open: that another machine on the network is refused. The check of point 14
  does not rely on the interface alone.
- Open: that macOS 15 obeys `/etc/resolver/localhost` with a port.
