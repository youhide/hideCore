# 0039. Remote engines through the user's own ssh

- **Status:** Proposed
- **Date:** 2026-12-23
- **Amended:** 2026-12-24, with all seven steps built. [What differs](#as-built) from the text below.

## Context

A Docker often runs on another computer: a server at home, a build machine, a small cloud host. The
user should see it in the app as they see their own, and use it in the terminal through a Docker
context of its own. The way there is SSH.

Who reaches a server by SSH has made that work already: `~/.ssh/config`, an agent, jump hosts, a key
in hardware, `known_hosts`. All of it has to go on working, and hideCore keeps no password and no key.

Whoever has a Docker socket is root on that computer. So the app must never leave in doubt which
computer a button acts on, and must not take the answers of a server for those of its own engine.

What follows was tried on Linux, with a delay between the two ends. Numbers, scripts and what was not
tried are in [the trial's notes](../spikes/remote-engines.md).

## Decision

**The app starts the user's own `ssh`, once for each engine it shows, and has it forward the far
side's Docker socket to a socket in `~/.hidecore/run`. The list of engines is Docker's own contexts
over `ssh://`.**

### 1. The connection

1. **One `ssh` carries everything.** Each request is a channel in it. At a round trip of 100 ms a
   request took 259 ms, against 1169 ms for an `ssh` each, as Docker's own command does it.
   `docker.rs`, `live.rs` and `buildkit.rs` get a path to a socket, as today.
2. **The same `ssh` finds the socket.** It runs a short script on the far side, which names the socket
   that `docker` there would use, or else the first it finds: Docker's, rootless Docker's, Podman's. It
   says why, if the user may not open it. Then it waits for the end of its input, so `ssh` ends with the
   app, also when that is killed. The forward is asked for afterwards, through a control socket of our
   own. So there is one login, and one question for a one-time code.
3. **The user's settings for the host hold, but for these:** other forwards, a command, a terminal, the
   agent's and X11's forwarding and the user's own shared connection are turned off for this one. They
   are for a person at a shell, and a port that is taken would end ours.
4. **It lives in `hidecore-client`, in the app's process,** not in the daemon. The app can ask the user,
   and a remote engine works while hideCore's own is stopped. The daemon knows nothing of it.
5. **It is there only while it is looked at.** It is made when the user chooses the engine, never at the
   app's start, and ends five minutes after another was chosen or the window went away.

### 2. Questions

`SSH_ASKPASS` is `hidecore` itself, which a variable tells what it is for, with
`SSH_ASKPASS_REQUIRE=force`. It hands the question to the app
through a socket of the user's, and gives back the answer. The app shows it in the window of the
engine that is being connected.

- **An unknown host's key is shown with its fingerprint, and needs a click.** `ssh` writes it to
  `known_hosts`, not hideCore. Where the user's file accepts new keys by itself (`ssh -G` tells), this
  connection asks all the same. A changed key is refused by `ssh` without a question, and the app shows what
  `ssh` said. It has no button to go on.
- **A jump host goes by the user's own file.** Our options do not reach it. If the file accepts unknown
  keys there, the app says so before it connects.
- **A passphrase or a code is typed, passed on and forgotten:** never written, logged or used for a second
  question. What a server says is shown as its words, with the `(user@host)` that `ssh` puts before
  them, and without control characters.
- Closing the question ends the attempt. Beside it is the command to try in a terminal.

### 3. When it breaks

- `ssh` asks for a sign of life after 5 s of silence, and gives up after two. A dead link was noticed
  after 10.7 s, and one that was silent for 8 s went on. After the computer woke, or when the window comes to
  the front, the app asks at once, and waits 3 s.
- **A lost engine keeps its lists, dimmed, with "Last seen 2 minutes ago" and no verbs.** The daemon's rule,
  that nothing runs in a VM that does not, is wrong here: containers go on over there.
- It tries again after 1, 2, 4 seconds and so on, up to a minute, and at once when the user asks or the
  computer woke. **Only the network is tried again.** After a refused key, an unknown host or a
  question that was closed, it waits for the user. So does an engine whose last login asked for something:
  nobody is asked for a code out of nowhere.
- Every request that is not a stream gets a time limit, and says so when it passes. An action whose
  answer is lost is never repeated: the app says that it does not know, and reads the list again.
- On a slow link the lists are asked for at once (293 against 939 ms), and so are the numbers of Activity
  (259 ms against 2.3 s for 11 containers), eight at a time. It looks every five seconds. A log begins with a
  thousand lines, not ten thousand.

### 4. The list of engines

- **Every context over `ssh://` that the user has is in the list,** by its name. hideCore keeps no second
  one. `unix://` contexts are other engines of this computer, and stay with the migration.
- **Add writes a context,** as `docker context create` would: a name, and `ssh://user@host`, with the
  socket's path if it is not the usual one. The hosts of `~/.ssh/config` are offered. The name is the
  host's, unless a context has it. It is written only after a connection worked. The mark
  `"hideCore": {"added": true}` in its metadata says whose it is.
- **Remove takes away only a context with that mark,** after a question, and only the context: nothing on
  the server. One of the user's own has no such button. If it was the current one, Docker goes back to
  hideCore.
- **`hidecore leave` and `hidecore delete` leave them.** They work without hideCore, and `leave` runs at
  every upgrade through Homebrew.
- Choosing an engine in the app does not change where `docker` goes. "Use in terminals" does, and says
  what the current one is.

In the terminal it is Docker's own way, with an `ssh` for each command: 1.3 s for `docker ps` at 100 ms.
A context for our forwarded socket would be faster and would work only while the app shows that engine. Who
wants it faster shares connections in `~/.ssh/config` (`ControlMaster`). The app can say so. It does not write it.

### 5. The app

The sidebar gets a switch at its top: **This computer**, then the engines. The app always opens on this
computer. Everything under it belongs to the engine it names.

| Page | With a remote engine |
|---|---|
| Projects | As here, without the address. The folder is one over there: text, with the computer's name. |
| Containers | As here. |
| A container | Overview: ports are text, `8080 on server`, and open no browser. Mounts are folders over there. No address under `hidecore.localhost`. Logs, environment, labels and inspect as here. |
| Shell | `docker --context NAME exec`, in the user's terminal. `ssh` asks there. |
| Images | As here, without Files. |
| Volumes | As here, sizes only when asked for: Docker reads every file for them. Without Files. |
| Networks | As here. |
| Builds | As here, if the engine tells them. Podman has none. The folder of a build is one of whoever built. |
| Machines | Not shown: they are this computer's. |
| Activity | Containers only, and "of 16.9 GB on server". Without the VM's line, machines and "Where the memory goes". The disk's column is there if the engine counts it, not if this computer does. |
| Commands | Docker's, each with `--context NAME`. hideCore's own are not shown. |
| Settings | The app's, the same everywhere, and it says "This computer" over the VM's part. |
| Menu bar, tray | This computer's only. |
| Welcome, copying from another engine | This computer's only. |

**Which computer it is:**

- The engine's name is in the row at the top of every list and every pane, in a color that is not used
  for this computer, and at the foot of the sidebar in the place of the engine's state.
- **Every question names it, and so does its button:** "Delete the container web-1 on server?", "Delete on
  server".
- **An action belongs to the engine it was asked for,** not to the one that shows when the question is
  answered. What is open, selected or being done is kept by engine and ID: two engines can both have a project
  `shop`. Changing the engine closes the pane.

### 6. Safety

- **A remote socket is root over there.** Add says so once. The forwarded socket is as good, so it is 0600 in a
  folder of the user's alone, and is gone when the connection ends.
- **An engine is not believed.** Its answers were trusted because they came from our VM. A list or an event
  that never ends took all the memory of the prototype. So: at most 64 MB for an answer, 1 MB for a
  line, a limit for names and for how many items a list shows, and control and direction marks shown as
  such. These hold for our own engine too, and come first.
- Nothing that a remote engine says is opened, run or made a path on this computer. A shell takes plain
  names only, as today. There are no links to `localhost`: something else answers there.
- The host comes after `--` in `ssh`'s arguments, and a context whose host begins with `-` is not shown:
  contexts can come from others.
- **`tcp://` is not followed,** with TLS or without. Without it, everybody on the network is root there. Such a
  context is in the list, greyed out, with the reason. The app does not go by `DOCKER_HOST` either.

### 7. Other engines

- **No `docker` on the far side's `PATH`:** the app works, since it needs only the socket. The terminal does
  not, and the engine's page says so. On a Mac as the server this is common: its `ssh` shells have a short `PATH`.
- **Rootless Docker and Podman:** found by their sockets, and Add writes the path. Podman is called that. What
  it lacks is not hidden before it was tried.
- **An older API:** `docker.rs` asks for what the engine has. 20.10 (API 1.41) worked.
- **A server that forwards no sockets:** the app says so. `docker system dial-stdio` on the shared
  connection would work there, at 368 ms a request, and can come later.

## Steps

Each is useful by itself.

1. **Limits on what an engine may answer,** and times: in `docker.rs`, for our own engine too.
2. **The connection,** in `hidecore-client`, with its states, tried by `lab.sh`'s `sshd` in the tests that
   need root. Only hosts that ask nothing.
3. **Looking:** the switch in the sidebar, contexts that are there already, the lists, panes and logs, with the
   computer's name. No verbs yet.
4. **Doing:** verbs that belong to an engine, their questions, and the shell.
5. **Questions in the app,** through `SSH_ASKPASS`. Until then the app shows the command for a terminal.
6. **Add and Remove.**
7. **Activity and builds,** for a slow link.

## As built

All seven steps are there. Where this says something else than the text above, this holds.

- **It is off until the user sets one up, in Settings,** under "Other computers". There every context over
  `ssh://` is listed with a switch, and Add. Only one that is switched on is in the sidebar, and without any
  the app has no trace of this: nothing is read, and no `ssh` runs. A context that others made is
  therefore not in the sidebar by itself. The names that are switched on are the app's own (`app.json`).
- **`ssh` asks in the app** (step 5), on the page of the server that is being connected, or in Settings under the
  address that is being added:
  - *Who calls.* `SSH_ASKPASS` is the app's own program, not `hidecore`: it is always there, and of the same version. A
    variable names a socket, and another a random word made for this connection. The socket is in the
    connection's folder, 0700, and is there only while `ssh` logs in. A caller without the word is hung up
    on, and the user sees nothing of it.
  - *An unknown key* is shown with the server's name, the kind of key and the fingerprint. No button is chosen
    beforehand, Enter and Space do not say yes, and "Trust This Server" does nothing in its first 0.7 seconds on the
    screen, so that a click meant for something else cannot hit it. `ssh` writes `known_hosts`. We
    ask for `StrictHostKeyChecking ask`, also at a jump host, so a file that accepts new keys does not do it here.
  - *A changed key* is refused by `ssh` without a question. The app says so, and offers only to try again.
  - *Words of `ssh` or the server* are in a frame that says whose they are, without control characters. What begins with
    the `(user@host)` that `ssh` puts before a server's words is only ever a question for a secret, whatever it says. So a
    server cannot make one look like the question about a key. (`ssh` does that since 8.5.)
  - *Any other question for yes or no* is answered with no, such as a key that differs from the one known for the
    address. The terminal is there for those.
  - *An answer* is typed as dots, cannot be copied, and goes to `ssh` through the socket and a pipe: in no argument, no
    variable, no file and no log. Its memory is wiped when it was handed over.
  - *Closing a question* ends `ssh` before its helper, so that no empty password is tried.
  - *Only an attempt that the user began asks.* One that the app makes by itself, and meets a question, waits for the
    user. So does a lost connection whose login needed something typed or touched.
  - *Connect in a Terminal* is beside every question, and opens the user's own `ssh`. The app tries again when
    they come back to it.
  - There is no `BatchMode` in our settings. Who has it in their own file is asked nothing, and is told so.
- **Our values reach jump hosts too.** They are in a file made for the connection, which then includes the
  user's. `ssh` takes the first value it finds and gives the same file to the jump host's `ssh`. So nothing has to be
  said about a jump host before connecting, as section 2 has it.
- **On Linux the sockets are in `$XDG_RUNTIME_DIR/hidecore-remote`.** In the home folder they would answer in a
  container that was given it. Without such a folder, and on macOS, they are in `~/.hidecore/run/remote`. What a
  killed app left there goes with the next connection.
- **One computer is shown at a time.** Choosing another one ends the first connection at once, and going back to
  this one ends it after five minutes, as closing the window does. **What is under way there goes on first:** the
  connection stays until it is over. The foot of the window tells of it with the server's name, and of what failed
  until that was read. Quitting asks about it.
- **What only Docker is asked for can be done there:** start, stop, restart, pause, rename, delete, delete what
  nothing uses, connect networks, run, pull, tag and push images, make volumes and networks. The server's name is in every
  question, on every button and in every menu line that loses something, and in the title of every form.
- **What touches this computer is left out:** folders and compose files, *Files*, saving and loading, a volume's copies
  and exports, pages in the browser, builds, making a container again, updating a project. A new container takes
  volumes and no folder. This holds by itself for what is added later: an item of a menu that calls code of its
  own is not there unless it says that it is of use for a server. Volumes have no sizes. Commands and Machines are
  not there.
- **Each computer has its own lists and its own connection,** so what was asked for one cannot reach another. The
  socket is in a folder that no other connection gets. `live.rs` refuses what is not Docker's, also if a page asked for it.
- **Activity shows the server's containers,** and what they use together "of 16.9 GB on server". It is the page of the
  computer that is chosen, and stays when another one is. Without a connection the last numbers stay, dimmed, under the
  line that says so. When it is back the curves begin again, because nobody looked in between. The disk's column comes with the
  first container that the engine counts it for.
- **Docker is asked for its version once for each connection,** not before every request, which was one more way there and
  back each time. A connection that is made again asks again: the engine may be another version by then.
- **BuildKit may send 1 MB before we say that it came,** here too. HTTP/2 has 64 KB unless told otherwise, and over
  100 ms that is 640 KB a second at best.
- **An engine that does not tell of its builds is said not to,** on the page of Builds.
- **Without a connection nothing is asked, and nothing waits to be.** The verbs come back with the connection.
- **The shell is the user's own `ssh` with a terminal,** and `docker --host unix://SOCKET exec` over there, not
  `docker --context NAME exec` here. Docker's command starts an `ssh` for each request, which asks for a code each time;
  this one asks once, and goes to the socket that the lists are from. The container is named by its ID, and only words
  that no shell can split are taken: anything else is refused. The server needs the `docker` command, and the app
  says so where there is none.
- **Pulling and pushing give the server the login** that Docker has here for that registry, as Docker's own command
  does. The forms say so.
- **On Windows each connection has an `ssh` of its own.** Windows' `ssh` listens on no socket and on no pipe, and shares no
  connections. All it can forward is a port of this computer, which is open to every program and every user of it, and
  whoever reaches this one is root on the server. So:
  - hideCore listens itself, on a pipe with a name nobody guesses, which only the user opens. For each connection to it
    an `ssh` runs `docker system dial-stdio` over there. Nothing listens on a port.
  - *Logins are made ahead and used again.* A small `sh` script over there carries one connection after the other.
    Two wait at least and six at most, and four log in at once. Only one that carried a question without a body (`GET`) is used
    again: nothing of it can still be on the way. The script says where a connection ends with a random word that is new
    each time.
  - *The first `ssh` carries nothing.* It asks the questions, finds the engine, and tells when the server is gone.
  - *Only an unknown server's key is asked about.* A password, a passphrase or a touch would be asked for at every login,
    also when nobody is there. The app says so, and names Windows' SSH agent as the way out.
  - *The server needs the `docker` command,* and is said not to have it. Podman's servers often do not.
  - All programs of a connection are in one job, which Windows ends with the app, however that ends.

## What it needs of the shared files

- `guest.rs`, `config.rs`, `protocol.rs`: **nothing.** No message, no setting. The guest and the daemon do not
  change.
- **The app's list of pages:** no new page. Each section has to say whether it is there for a remote engine
  (all of Docker's, Activity, Commands and Settings are; Machines is not), and `window.rs` needs a place over the
  groups for the switch.
- **`Store`** holds one `Live` for each engine that is connected, and the one that shows. `Action` is done on a
  `Live`, so it needs no field for the engine; `Store::doing` gets the engine in its key.
- **`Snapshot`** gets the engine (`This` or `Remote { name }`) and the state of its connection (connecting,
  asking, connected, lost since, needs the user). `Snapshot::engine` stays the VM's.
- **`Paths`:** a folder for the sockets, `~/.hidecore/run/remote`, with short names: a socket's path has 104
  bytes on macOS.
- `docs/ARCHITECTURE.md`: a line in the crates' table, one in the paths' and a section. `docs/SECURITY.md`: a
  section. `docs/ROADMAP.md`, and the index of ADRs.

## Alternatives considered

- **An `ssh` with `docker system dial-stdio` for each request:** what Docker's command does. Over four
  times as slow at 100 ms, a login each time, and a code each time where one is asked for. It needs `docker` there.
  Windows has it, with logins that are made ahead and used again.
- **A port of this computer on Windows,** forwarded by `ssh`: one process, and passwords would work. Every user, every
  program and every container that reaches the computer's own address would be root on the server.
- **`dial-stdio` on a shared connection:** 368 against 259 ms, a process here and two there for each request, and
  `docker` there.
- **A library, `russh`** (0.67.1, Apache-2.0): as fast for each request, 637 against 812 ms to connect, no process,
  and it does not need what `ssh` lacks on Windows. But `russh-config` 0.67.0 reads nine of the settings of
  `~/.ssh/config`, and no `Match` and no `Include`. Jump hosts, known hosts, hardware keys, certificates and a company's login
  would be ours to get right, one after the other, and each that is not is a server that `ssh` reaches and hideCore
  does not.
- **The crate `openssh`** (0.11.6): drives the user's `ssh` too, but with `BatchMode=yes`, so without questions, and
  on an asynchronous runtime.
- **The user's own shared connection,** where there is one: its forwards and its end are the user's. A
  one-time code is asked once more instead.
- **The daemon keeps the connections:** always there, also for the terminal. It cannot ask the user, would keep
  servers connected that nobody looks at, and all of it would pass through one more socket.
- **A terminal for the questions:** one more window, and the connection made there has to be handed to the app. It
  stays the way out.
- **Our own list of engines in `config.toml`:** a second truth beside Docker's, and the terminal would not know it.
- **All engines in one list:** the easiest way to delete the wrong thing.
- **Reading files of volumes through a container over there:** it would start something on a server for a
  look ([ADR 0020](0020-the-agent-reads-volumes-and-images.md)).

## Consequences

- What `ssh NAME` reaches, hideCore reaches, with nothing to set up on the server.
- A context that others made by hand is in the app at once, and one made in the app works without it.
- hideCore depends on the `ssh` of the system: 8.4 or later for the questions. An older one asks nothing, and is
  refused by servers that need an answer.
- `live.rs` no longer has one engine with one kind of state. That is the largest part of the work.
- An agent that only a shell's startup file names is not known to an app that was not started there. A key in
  such an agent is then asked for by its passphrase. `IdentityAgent` in `~/.ssh/config` works in both.
- **Windows** has a way of its own, with more processes and without passwords: see "As built". Its `ssh` before 8.4, as in
  Windows 10, asks nothing: a new server has to be reached once from a terminal there.
- To be checked on a Mac before it is accepted: `SSH_ASKPASS` from an app that Finder started, a hardware key's
  touch, sleep and a change of network.
