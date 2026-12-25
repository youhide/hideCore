# 0048. On Windows hideCore listens on Docker's usual pipe too, when asked and while nobody else wants it

- **Status:** Proposed
- **Date:** 2026-12-25

## Context

Docker's own commands reach hideCore through its context ([ADR 0030](0030-docker-commands-go-to-hidecore.md)). Some
tools know no contexts, and open the pipe that Docker's libraries have as their default,
`\\.\pipe\docker_engine`. With no other Docker there is nothing of that name. Tried on 2026-12-25, with hideCore's
context the current one: Docker's library for Node says `connect ENOENT //./pipe/docker_engine`, and the one for Python reads the
context and works. With no context at all, Testcontainers for Node says `Could not find a working container runtime
strategy`.

`DOCKER_HOST` helps, and the guide has it. It has to be set wherever such a tool starts, and Testcontainers for Node wants
the address written in a way of its own.

[ADR 0007](0007-coexist-with-other-engines.md) says when we may take Docker's usual place: if the user asks, and what was
there comes back. On the Mac that took a program that runs as root, and was withdrawn
([ADR 0034](0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md)). On Windows any program may make a pipe of
any name, with no administrator and nothing that stays behind: the name is gone with the program that has it.

### What can go wrong is somebody else's start

A pipe's name belongs to whoever makes it first, for the whole computer. Programs written in Go make theirs with
[go-winio](https://github.com/microsoft/go-winio/blob/main/pipe.go), whose `ListenPipe` asks that the name be new. What
that means for others, read in their sources and documentation, none of them tried:

| Who | What it does with the name |
|---|---|
| Docker Desktop | Listens on it. [A user's report](https://forums.docker.com/t/docker-desktop-fails-to-start-access-denied-on-pipe-pipe-docker-engine/148132) shows that it does not start without: `open \\.\pipe\docker_engine: Access is denied`. Who had the name there is not said |
| Docker's engine for Windows containers, the service `docker` | Its command line's default is this name, so it is taken to listen there. It starts with Windows, before any login |
| Rancher Desktop with Moby | [Listens on it](https://github.com/rancher-sandbox/rancher-desktop/blob/main/src/go/wsl-helper/pkg/dockerproxy/platform/serve_windows.go) by default, and on no other name. What the app does when that fails is unknown |
| Podman | [Listens on its own name, and on this one too if it is free](https://github.com/containers/podman/blob/v5.8.0/pkg/machine/shim/networking_windows.go). Without it, it says which `DOCKER_HOST` to set |

So a hideCore that has the name at login can keep another engine from starting, and the message that the user then sees
does not name hideCore. That is what this has to rule out.

## Decision

1. **A setting, off at first:** *Also answer tools that know no Docker contexts*, in Settings, **Docker**, and
   `[docker] usual_pipe = true` in `config.toml`. The daemon follows it at once, with no restart.
2. **Never beside another engine that is installed, running or not.** The daemon looks before it takes the name, and
   once a minute while it has it. Installed is any of these, all readable without an administrator:
   - Docker Desktop: its folder, `C:\Program Files\Docker\Docker` for all users or
     `%LOCALAPPDATA%\Programs\DockerDesktop` for one ([its documentation](https://docs.docker.com/desktop/setup/install/windows-install/)), or the service
     `com.docker.service`. The folder can be chosen at the installation, so its entry among Windows' installed
     programs counts too.
   - Docker's engine: the service `docker`.
   - Rancher Desktop: its entry among the installed programs, for all users or for one.

   Podman does without the name, and is no reason to leave it. If it came first, it keeps it.
3. **If the name is taken, it stays with who has it.** The daemon asks for it with
   `FILE_FLAG_FIRST_PIPE_INSTANCE`, as for its own pipes, so it can never get in beside another. It tries again
   once a minute. It is no error, and nothing waits for it.
4. **Giving it back closes everything.** A name is free only when its last connection is gone. A `docker events` that
   runs for days would hold it. So the connections that came by this name are ended when the setting is turned off or
   another engine was installed. Those on our own pipe go on.
5. **The same rights as our own pipe, and no wider:** the user alone, and no other computer
   ([ADR 0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md), section 4). Whoever opens it may do what the user
   may. A service that runs as another user gets "Access is denied".
6. **The app says how it stands,** below the setting: it answers there; or it does not, since Docker Desktop is
   installed; or since another program has the name.

What each moment does:

| When | What happens |
|---|---|
| At login, both start | With another engine installed we never ask for the name, so there is no race. With an engine that is not in the list, the first has it: if that is us, the other may fail to start. The guide names the setting for that case |
| Another engine is installed while we have the name | Within a minute it is free, before that engine's first start if its installer takes longer than that |
| Another user of the computer has hideCore too | The first who asks has the name. The other's tools get "Access is denied", and the app says so |
| An update | The daemon ends, and the name with it. The new one takes it again if it is free and still nobody else's. In between, a tool finds no Docker, as on our own pipe |
| `hidecore stop`, `leave`, the uninstaller | The name goes with the daemon. The setting stays in `config.toml`, as all others do, until `hidecore delete` |

**What has to change in our own code with it.** Three places take whoever listens on this name for another engine: the
list to copy from (`migrate::sources`), the answer to whether there is another engine to give Docker's commands back
to (`context::has_other`), and `migrate --from default`. With this they would find hideCore itself. They have to ask whether
the daemon has the name.

## Alternatives considered

- **On without being asked, if the name is free,** as Podman does: fewer steps. But who installs Docker Desktop
  afterwards has a program that does not start, and only point 2 stands between, which goes by a list.
- **`DOCKER_HOST` among the user's variables:** no name to fight over. But it overrides every context
  ([ADR 0034](0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md)), so `docker context use` would do nothing, programs
  that run do not see it, and it stays behind if we go in a hurry.
- **A context as Docker's default:** what we have. The tools in question do not read it.
- **Only the guide:** what we have too. It is enough for who reads it. The error does not lead there.

## Consequences

- Tools that know no contexts work without a variable, for who turned one switch.
- We have a list of other engines to keep. One that is missing in it is the risk that is left.
- Nothing of it stays on the computer: no file, no service, no entry of the registry's.

## Open

- **Nothing here was tried.** The first trial needs a computer with no Docker of the user's on it: the libraries on this name,
  then Docker Desktop and Rancher Desktop installed while we have it, and started while we have it.
- Whether Testcontainers for Node works on the default name. It fails on ours as `DOCKER_HOST` has it, since it drops the
  `/./` of the address.
- How the installed programs call themselves in the registry, for point 2: to be read on a computer that has them.
- Whether the installer of Docker Desktop itself looks for the name.
