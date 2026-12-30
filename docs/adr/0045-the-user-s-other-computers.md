# 0045. The user's other computers: paired by hand, and for builds unless told otherwise

- **Status:** Proposed. It is the security that the feature has to have, written before its code. The connection and the pairing
  are built (`crates/hidecore-peers`), and nothing uses them yet.
- **Date:** 2026-12-24. The points that were open were answered on 2026-12-30, on Linux and from what the systems'
  makers write. What still needs a Mac or a Windows computer is [listed at the end](#to-be-tried-on-a-mac-and-on-windows).

## Context

Somebody with several computers on one network wants to use one from another: a heavy build on the desktop,
started on the laptop. [Remote engines](../ROADMAP.md) over `ssh` need an SSH server and an account set up. This is for
hideCores that find each other and ask for nothing but a yes.

It makes hideCore listen on the network, which it does nowhere today except for ports that the user published.
And who has a Docker socket can do what its user can ([SECURITY.md](../SECURITY.md)): a container takes the home
folder with `-v`, and with that the settings of the shell. So this is the most dangerous thing that hideCore
could offer.

### Whom it has to hold against

1. **Anybody on the same network,** as in a café, an office or a home with a television that was taken over. They
   can read, change and answer in another's name whatever is sent.
2. **A paired computer that was taken over later,** or was lost.
3. **A container** on a paired computer, also one that was given the whole home folder.
4. **A web page** that the user has open.
5. **The user in a hurry,** who presses yes.

## Decision

**Off by default. Two hideCores are paired by a person at both. After that each takes connections only from
the keys it knows, and gives builds only, until its own user gives more.**

### 1. Off means off

- As installed, nothing listens, nothing is announced and nothing is looked for. All of it is in Settings. Turning it on
  at one computer turns on nothing at another.
- **There are two switches: "Build for other computers" and "Build on other computers".** Only the first one listens.
  Who only sends builds opens no port, and its system's firewall has nothing to ask.
- **Off again** closes the port and every connection at once. Pairs are kept, and Remove takes them away.
- An update never turns it on.

### 2. Being found

- **A computer announces itself only while its user has the pairing page open,** for a few minutes at most. The name of a
  computer is often that of a person. At all other times hideCore announces nothing.
- It is announced and looked for by the system's own service: Bonjour on macOS, Windows' DNS-SD and Avahi on Linux. Two
  programs on the port of that service [disturb each other](https://www.rfc-editor.org/rfc/rfc6762#section-15), and on
  Windows a program with a socket of its own there would be one more question of the firewall. Where the service is
  missing, or the network does not pass it on, the page shows the address, to be typed on the other.
- **A pair finds itself again without being announced.** While paired, the builder says its addresses and its name in the local
  network (`pc.local`). Later the sender tries these, the name through the system. The user can put another address in.
- What is found is a hint. Who it is, only the key says.

### 3. Pairing

- **Each hideCore has a key of its own,** made when this is first turned on. Pairing is each learning the other's.
- **Both show the same six digits, and both users say that they match.** One side alone cannot pair.
- **The digits are made of both keys and of a random number from each side, to which each is bound before it sees the
  other's.** Digits made of the keys alone would not do: who stands in between tries a million keys in
  seconds and finds some that show the same. Bound first, each try is one in a million, and there are three.
- The order, over a connection of TLS that both keys are in already. Each random number has 256 bits:
  1. The one that was called sends a hash of both keys, of what is particular to this connection
     ([RFC 9266](https://www.rfc-editor.org/rfc/rfc9266)) and of its random number.
  2. The caller sends its random number.
  3. Only then the first one shows its own, and the caller compares it with the hash.
  4. Both make the digits from a hash of both keys, what is particular to the connection, and both numbers.
  5. Each sends its user's yes or no. There are two minutes for it.
  6. Who has said yes and has the other's yes says who it is: its name and where it is found. Who gets that knows
     that its own yes has arrived, and **only then keeps the key.** There are ten seconds for it.

  A no, a page that is closed, a connection that ends or a time that runs out leaves nothing on either side. One case is left, as with
  any last message: that of step 6 is lost on one way. Then one side knows the other, and is not known by it. Both users
  had said yes, nothing works between the two, and they pair again.
- This is how
  [Bluetooth](https://www.bluetooth.com/wp-content/uploads/Files/Specification/HTML/Core-54/out/en/br-edr-controller/security-specification.html)
  and [ZRTP](https://www.rfc-editor.org/rfc/rfc6189#section-4.4.1.1) bind the digits.
- **One pairing at a time,** each with new random numbers. Many at once would give who stands in between
  [more than one try in a million](https://doi.org/10.1007/11535218_19).
- **Three failed tries end the pairing page, on either side.** The one that is called knows the digits first, and can leave without a word if
  they do not suit it. So the caller counts that as a try as well, tells the user that somebody may be in between, and never tries
  again by itself.
- A try begins when one of the two can know the digits. Before that a stranger that says nothing would keep the page from the
  right computer. Somebody who goes on to the digits can still use up the three tries: the user sees that a stranger asked, and opens the page
  again.
- The page never opens by itself, and a request from the network opens no window: else whoever asks often enough gets a yes. Its five
  minutes go on while the computer sleeps.
- **Pairing goes one way at a time.** That the laptop may build on the desktop does not let the desktop do
  anything on the laptop.

### 4. The connection

- **TLS 1.3 only, with both keys, by `rustls`,** which hideCore has already. No protocol of our own, no
  certificate authority, no password, and no way to carry on without it.
- **The keys go as they are,** without a certificate around them
  ([RFC 7250](https://www.rfc-editor.org/rfc/rfc7250)). So nothing of a stranger's has to be taken apart but a key of a fixed length.
- **They are of the kind P-256, on all systems.** It is the one kind that Windows' security chip and Apple's keep inside.
- **No connection is taken up again** from an earlier one, as TLS can. It would not ask for the key, and let in who was removed since.
- **What is sent today could be read by a quantum computer of the future,** by somebody who recorded it. The part of TLS against that is not in
  `ring`, which hideCore has. What has it needs a C compiler on each system. A secret that has to hold for decades does not belong in
  a build that goes over a network that others are on.
- **Three things are known of a stranger before the handshake ends:** its address, the first message of TLS, and its key. At most 32
  may be in the handshake at once, 8 of them from one address, each for ten seconds. A paired computer may have 64 connections.
- **Somebody in the network can keep the door busy.** Four addresses, which one computer can have, fill these places. Eight more are for
  addresses where a paired computer came from before. One that comes from a new address then waits, and builds at home.
- **Who can call a computer that builds for others can tell it from any other,** in each network that it goes to: in TLS the called side shows its
  key first. It says no name, but it is the same key each time. Off, it does not answer.
- **An unknown key is refused in the handshake,** before any code of hideCore's reads a byte. There is a limit for how
  many may try at once and for how long.
- It answers only addresses of the networks that the computer is in, never the Internet.
- **A web page cannot reach it:** it has no key.

### 5. What a paired computer may do

Its own user chooses, for each, on the computer that is used:

| | |
|---|---|
| **Builds** (the default) | Builds, and takes back what it built. No container of the user's, no volume, no image that is there, no shared folder, no machine. |
| **All of Docker** | Everything, and so whatever the user of that computer can do. The app says it in these words, and asks once more. |

- **The gate for builds is a list of what is let through,** and all else is refused, also what a later Docker adds.
  hideCore has such a gate already, for the socket that only watches.
- A build gets no privileges over there and no network of the host's, whatever it asks for.
- **It is limited** in processors, memory and disk, so that nobody's build stops the computer of another. Processors and
  memory are for all paired computers together, the disk is for each.
- **A build reaches the Internet, and nothing of that computer, its containers, machines and cluster, nor of private
  networks.** That computer's user can open the private networks for one pair, below a sentence that says why one would: a
  company's own registry or package server. The computer itself, its containers, machines and cluster stay closed then too.
- Commands on the computer from its machines (`host-exec`), hideCore's settings, updates and the pairs themselves are
  never within reach, with either.

### 6. The other way round

Who sends a build trusts the computer that does it:

- **It sees the project's files, the secrets given to the build and the logins of registries that the user has in Docker.**
  It gets those that it asks for, not only those that the build needs: `docker buildx` answers for any registry. The app says so
  where a computer is chosen for builds.
- **The image that comes back is that computer's word.** So a build goes only where the user chose. If that computer is
  away it runs here. It never goes to another.
- Its answers have limits, as in ADR 0039: no list or line without an end, and nothing that it says is opened or run.

### 7. Where the key is

**It is never asked for.** hideCore starts with the computer, and a question at each start would soon be answered without
being read. A container with the whole home folder can read a file in `~/.hidecore`. With the key in one, a bad container
on one computer would have them all. So:

| | Where the key is | Who has a copy of the home folder |
|---|---|---|
| macOS | The login keychain, for `hidecored` alone, as in [ADR 0027](0027-local-https-is-asked-for-and-limited-to-our-names.md) | Has to guess the user's password, and then has all their passwords |
| Windows | In the security chip (TPM), which signs and never gives it out. Without a chip, encrypted by the user's data protection | Has nothing. Without a chip has to guess the password, and an account without one is open |
| Linux with systemd 256 or later | Encrypted by [`systemd-creds --user`](https://www.freedesktop.org/software/systemd/man/latest/systemd-creds.html), whose own key only root reads, or the security chip has | Has nothing |
| Linux before that | The user's keyring, if it is open. hideCore waits until it is, and never asks to open it | Has to guess the password |
| Linux with neither | The user is told, and may choose a file | Has the key |

- `systemd-creds --user` is in Debian 13, Ubuntu 26.04, Fedora 43 and later, and Arch. Debian 12 and Ubuntu 24.04 are before it. On Debian 13 it
  worked for a user without rights, over `ssh` and in a service of the user's, without a question, in 0.4 s **[seen]**.
- **The list of pairs is signed with the key.** It stands in `~/.hidecore`, and whoever could write a key into it would be let in.
- **An old list does not count.** Put back, it would let in again who was removed. Each list has a number, one more than the last, and the
  newest is kept beside the key. A list with a smaller one is refused, and the user told. This holds where a container
  cannot put back the number as well: on macOS it is in the Keychain, on Windows in the registry, whose file Windows holds while the
  user is there. **On Linux it does not hold:** all that a user may write for good is in their home folder. A container that may write there
  can put an old list back, and it counts from hideCore's next start on. The way out is that this computer gets a new key,
  which Settings has as a button. Then all its pairs are gone.
- **What the disk or the keeper does not take** is never more than the user wanted. Who is removed, or may do less, is out at once in any case, and
  stays out until the next start. That it could not be written is said. Who could not be written down is not let in.
- **A copy of a computer is another computer.** A Mac that was set up from another's backup has its login keychain, and so its key. Beside the
  key stands which computer it was made on (its hardware's ID on a Mac, the installation's ID on Windows and Linux). If that is another,
  hideCore makes a new key, forgets the pairs, and says that they have to be paired again. A key in a security chip does not come along at all.
  What is not noticed is a disk that was cloned with everything on it, on Linux without a chip or on Windows without one:
  nothing that a user may read tells the two apart.
- **A keeper that does not answer is no keeper without a key.** hideCore then waits, and never makes a new key over the old one.
- **What pairs, removes and gives rights is asked for where no container gets.** On Linux a container with the home
  folder reaches the daemon's own socket in `~/.hidecore/run`, also when it was given the folder to read only
  **[seen]**. It could answer its own question there. So on Linux these requests, and the way in for
  `docker --context`, are on sockets in the user's `$XDG_RUNTIME_DIR`: the box in which containers run does not have that
  folder **[seen]**, whatever is given to them. `/tmp` would not do, the box has it. On macOS a socket in a shared folder does not answer, so
  `~/.hidecore/run` is right. On Windows it is a pipe that only the user may open.
- **No keeper helps against a container that may write in the home folder.** It can leave a program there which runs as
  the user at the next login. [SECURITY.md](../SECURITY.md) has to say so here as well.
- No key, digits or secret of a build is ever in a log.

### 8. Seeing it, and ending it

- The menu bar's icon and the page say while another computer uses this one, and which.
- Settings lists each pair: its name, what it may do, when it was last here.
- **Remove counts at once,** also for what runs just then, and needs nothing from the other side: a lost laptop is
  removed on the others.

## Before it is released

Each of these is tried, and what cannot be tried is written in SECURITY.md:

1. Somebody in between while two pair: the digits differ. The same with keys chosen to match.
2. An unknown key, a removed one, one of a pair of another computer's, an older TLS, no TLS, a thousand at once.
3. Everything of Docker's API through the gate for builds, each path and also its odd spellings, with `--privileged`, the
   host's network, a mount of a folder and a build that wants the socket.
4. A container with the whole home folder, on each system: it finds no key, and no way to the other computer.
5. Random bytes at everything that is read before a pair is known, for hours.
6. With it off: nothing listens and nothing is sent, as seen from the network.
7. A reading of all of it by somebody who did not write it.

1 and 2 are tests of `hidecore-peers`, over real connections on one computer, and so is 5 for two seconds at each run
(`HIDECORE_HARM_SECONDS` for longer).

## Docker's builder alone

The question was whether the builder can be given without the rest of Docker. **Docker's own cannot. A second BuildKit,
with nothing of the user's in it, can.** Tried on 2026-12-25 on Linux x86_64, with Docker 29.10.1 (BuildKit
0.35.1 in it), `docker buildx` 0.39.1 and BuildKit 0.35.2 by itself.

### Docker's own, behind a list of paths

`docker build` asks for four things only: `/_ping`, `/version`, `/grpc` and `/session`. Compose adds `/info` and works without an
answer about the image. With all else refused, builds went through and `docker ps` and `docker run` did not. But whoever has these four
also could:

| | |
|---|---|
| **Read every image** | BuildKit's connection has the store of contents beside the builds. It listed all 659 pieces that were in Docker, without a name being asked, and gave those asked for. `COPY --from=` a private image brought its files too. |
| **Put another image in one's place** | A build tagged as the user's own `private/app:1` took that name. What the user starts next under it is the sender's. |
| **Read the logs of the user's builds** | With a token in them that had been a build argument. The list of builds and of the cache is there too. |
| **Read the user's build caches** | A cache mount (`RUN --mount=type=cache`) is found by its `id`. |
| **Have the computer's network** | `--network host` is allowed as Docker comes: the build saw all its interfaces. Docker's configuration can forbid it, for the user too. |
| **Reach what listens there** | `ADD http://127.0.0.1:…` read from a server on the engine's own `localhost`. `RUN` reached a container of the user's by its address. |

`security.insecure` was refused.

A finer list, of the calls inside `/grpc`, takes away the store, the history and the pruning. It does not help with the rest: which images a
build reads and which name it writes is inside the build itself, and the program that reads the Dockerfile, which may be any
image, asks for more while it runs. So `/grpc` cannot be made safe from outside.

**`/build`, the old builder,** is worse and less. It reads the user's images, took the name `nginx:latest`, and was let
have `--network host`. It has no `RUN --mount`, so no secrets and no caches, and its result stays in Docker: bringing
it back takes one more path.

### A BuildKit of its own, with buildx's `remote` driver

It has its own store, so there is nothing of the user's to read or to replace: a build `FROM` the user's private image looked for it
in a registry. It speaks gRPC and nothing of Docker's API, so one connection of TLS can carry it whole.

- **`docker buildx build --builder NAME` works,** with secrets, `--load`, a local cache as output, and Compose with a service
  that is built from another. Ctrl-C ended the `RUN` over there, and so did a lost connection.
- **Both entitlements are refused** as it comes, `network.host` and `security.insecure`, also when the sender allows them.
  What a `RUN` has are Docker's usual capabilities and a seccomp filter.
- **It needs a list too** ([as built](#its-list)). The connection offers the store of contents, the history and pruning here as well. These calls were
  enough for all of the above, and the rest was refused: `Solve`, `Status`, `Session`, `Info` and `ListWorkers` of
  `moby.buildkit.v1.Control`, and `Ping`, `Return`, `Solve` and `Evaluate` of `LLBBridge`. Others of `LLBBridge` that a Dockerfile's program may
  ask for (`ResolveSourceMeta`, `ResolveImageConfig`, `ReadFile`) did not come up. `NewContainer` and `ExecProcess` are for a
  debugger, and stay out.
- **One for each pair.** Two senders to one BuildKit share its caches: a build read what another had left in a cache mount.
- **Memory and processors** are limited as for any container: a build that wanted 3 GB with a limit of 2 GB lost that
  process, and the builder went on. BuildKit's own limit for its disk is swept now and then and stops no build, so the disk needs
  a limit from outside.

**What it lacks,** beside a builder in the same Docker:

- **The image comes back whole, each time.** `--load` sent 30 MB for an image of 118 MB, compressed, also when only one small file had
  changed, and when nothing had. On a slow network that is what the user waits for. By its design `--push` to a registry
  sends only what is new; that was not tried.
- **Images of the sender's are not there.** `FROM` one that is only on the laptop fails. It can be sent with
  `--build-context NAME=oci-layout://…`, which hideCore would have to do by itself. This was tried.
- **Plain `docker build` does not go there** by a context alone. [How it does](#how-docker-build-gets-there) was found later.
- **It is one more program:** BuildKit's daemon is 82 MB as a file, and took 66 to 69 MB of memory with nothing to do. So it
  should run only while a paired computer builds.

### What a build could still reach

- **The network, as the other computer has it.** With a bridge of its own (`--oci-worker-net bridge`) a `RUN` had no way to the builder's
  `localhost`, but it did reach a container of the user's by its address. `ADD http://…` and git sources are fetched by BuildKit
  itself, not in the build's network: it read its own `localhost`. So it needs a network of its own, with rules that refuse the
  computer, its containers, its machines and its cluster. What is in the user's network or VPN stays open unless that is refused too, and
  then a company's own registry does not work: its user has to be able to choose. [This was tried later](#its-network).
- **The kernel.** A build runs as root in a container of that kernel, as any image that one starts. In hideCore's virtual
  machine a hole in it ends there. On Linux there is no such wall. BuildKit itself ran with `--privileged` here, and
  [later without](#its-box).
- **BuildKit's own mistakes,** as it reads what the sender says.

### What follows for 5

**Builds go to a BuildKit of their own, one for each pair, in a box with its own network, disk and limits, behind a list of
gRPC's calls. Never to Docker's.** All of Docker stays the other choice, with its question.

Not tried: macOS, Windows and Apple silicon; TLS in between; two processors in one build; how much it is slower than at
home over Wi-Fi; buildx's `remote` driver on Windows, whose code has named pipes; what is sent to it on purpose to break it.

### Its box

Tried on 2026-12-30 on Debian 13, with BuildKit 0.35.2 as a program in a Linux machine of hideCore's
([ADR 0031](0031-on-linux-a-machine-has-ids-of-its-own.md)):

- **It builds there without any right on the computer,** with overlays, and took 64 MB of memory with nothing to do. Root in a
  build is a user ID that nobody has outside, not even the owner of the engine. So a hole in BuildKit or `runc` leads to
  nobody's files. The builder's box is made as a machine's is, without the shared folders and the user's own ID that a machine has.
- **BuildKit is not in the app.** It would be 82 MB for everybody. It comes from its own image, by its digest, when "Build for other computers" is
  turned on for the first time, as k3s does ([ADR 0038](0038-kubernetes-is-k3s-on-our-docker.md)). Without a network the switch says so, and
  stays off. The guide says what is downloaded, and its licenses. `runc` and `git` are the engine's.
- **Its disk is limited by looking.** A user without rights can give a folder on Linux no limit: quotas, and a disk in a file, want root. So
  the engine looks at two things while a builder runs, and stops it: how much is free on the disk, a few times in a second, which costs
  nothing, and how much the builder's folder has, less often: when the disk lost as much as the builder may still have, and once
  a minute, since what somebody else deletes at the same moment hides what a build writes. The first is what keeps the computer
  going, whoever fills the disk, and is looked at also while the folder is added up, which has a thread of its own. Counted are the
  files in the folder and those that were deleted but are still open, also by a thread with descriptors of its own, or mapped. A
  builder may have two million files, not more folders than the engine can hold in mind with 64 MB, and not more open ones than it
  looks through, and leaves a twentieth of the disk's own number of files free. Not counted are descriptors on their way through a
  socket. On Linux the engine is not told the size of a file that is only mapped: it counts what is mapped, at most what the disk
  has lost since the builder started. It is done the same way on all three systems. What a build writes between two looks is over
  the limit.
- **Over its limit, a builder ends and begins again empty.** BuildKit keeps its cache below seven tenths of the limit by
  itself, so what goes beyond is mostly the build that runs. The other computer reads why in the build's own output.
- **It is there only while it is needed.** It starts with the first connection, in about two seconds, and ends five minutes after the last. All
  builders together have 16,384 processes at most.
- **Nothing in it can hold up or bring down the engine.** A build can nest folders and cgroups without end, fill the queue of its
  socket, or not end when it is told to. So the engine walks through folders without recursion, waits for nobody without a limit, and a builder that is
  to stop does so also while it starts. The folder that it shares with the engine is 1 MB of memory.
- **What the engine opens in the builder's folder it does not trust.** Root in there can put anything in the place of BuildKit's socket, also
  a link to Docker's own. So the engine connects to the very file that it looked at, and only if that is a socket.
- **It is not on the machines' bridge.** What goes between two on one bridge passes no rule of the engine's network. It has a
  line of its own to the engine.

### Its list

The engine takes the builder's connection apart, up to the calls, and passes on those of its list. All else gets the answer that gRPC has for a
call that is not there, with a sentence, and BuildKit does not hear of it.

- `Info`, `ListWorkers`, `Session`, `Solve` and `Status` of `moby.buildkit.v1.Control`.
- `Evaluate`, `Inputs`, `Ping`, `ReadDir`, `ReadFile`, `ResolveImageConfig`, `ResolveSourceMeta`, `Return`, `Solve`, `StatFile`
  and `Warn` of `LLBBridge`, with which the program that reads a Dockerfile asks for more. buildx itself asks for `StatFile` when it
  builds from a git address.

Tried with buildx 0.39.1 on Debian 13: secrets, the ssh agent, cache mounts, a cache as output and as input, `linux/arm64` on x86_64, images, folders and
archives as output, and Compose. Refused were `docker buildx du`, `prune` and `history`, both entitlements and devices.

### Its network

Each builder has a network of its own, and between it and the engine's another one, in which nothing runs. The rules are in that one, and a second
time, shorter, where it meets the engine: from there only what the first one passed goes on, and only to the outside.

The rules stand outside of the builder's box, where nothing in it can change them, and go by the address that is
called in the end. Tried with the builder in a network of its own on Linux:

| | `RUN` | `ADD http://…`, by BuildKit itself |
|---|---|---|
| A server of the Internet, by address and by name | reached | reached |
| The home network, a container of the user's, the computer by each of its addresses | refused | refused |
| The same by a name that leads there, by a redirect from the Internet, or as `0x0a000005`, `167772165` and `[::ffff:10.0.0.5]` | refused | refused, where it was tried |
| `127.0.0.1` | the build's own | the builder's own, where nothing listens |

A git source is fetched by the same way, and was refused. `--network=host` was refused by BuildKit.

- **Refused are** the addresses that are [not of the Internet](https://www.iana.org/assignments/iana-ipv4-special-registry/): private
  ones, `100.64.0.0/10`, `169.254.0.0/16`, multicast and the rest of that list.
- **Also the computer's own addresses and the networks that it is in,** which hideCore looks up at each new connection. A computer can have an
  address of the Internet, and its neighbors too.
- **A builder that has more than 8,192 connections is ended.** Linux has one table of them for the builders, the containers and the machines, and
  no way to give a part of it to each.
- **A build has no IPv6.** There every device at home has an address of the Internet, and the rule above would hang on
  that list alone.
- **Names** are answered by the engine's resolver, as for any container. A build can so learn that a name exists in the private network, and
  its address, but not reach it.

### How `docker build` gets there

Tried with `docker buildx` 0.39.1 and Compose. **`docker --context pc build .` works as it stands in the roadmap, if a buildx builder has the
name of the context.** buildx then takes that one. It has to be made before the context, since buildx refuses the name of a context that is there.

- **Compose goes by the engine's address and not by the context's name.** It took the builder once that was made the default for this address:
  `DOCKER_HOST=ADDRESS docker buildx use --default pc`. So each computer needs a socket of its own here.
- `--load` is not needed: the builder is made with `default-load=true`, and the image is in the user's own Docker afterwards.
- **For a pair that may only build, the context's engine is the user's own Docker, behind a list:** what `docker build` and
  Compose ask for a build, and taking in the image. All else is refused with a sentence that this computer only builds. Otherwise
  `docker --context pc ps` would show the containers of this computer under the name of the other.
- **Builds without a context** go to the computer that is chosen in Settings, by the same default for hideCore's own address and
  context. What the user had chosen before is put back when that ends.
- **If the other computer is away, the build runs here,** through the same builder: hideCore passes the connection on to
  the user's own Docker (`/grpc`). A build with a secret and one of Compose's worked that way. The app says it, and so does the build's own
  output, since the app may be closed: `[hideCore] pc does not answer: building on this computer` is its first step. hideCore puts one
  message of its own before BuildKit's in the answer to `Status`, with a step's name and time and nothing else, and leaves
  BuildKit's as they are. Tried with buildx in its plain, terminal, `rawjson` and quiet output, with Compose, and with a build that fails.
- **`DOCKER_BUILDKIT=0`** is the old builder. It never goes there, and the list refuses it.

Without a builder at the other end of the socket buildx waited 20 seconds before it gave up. So hideCore has to know sooner.

## What the systems ask when a program listens

Only a computer that builds for others listens. On all three the user turns it on by hand, so a question of the system's comes right after it, and
Settings says before what will be asked.

| | What it asks | After a no |
|---|---|---|
| **macOS, firewall** | With the firewall on it may ask whether hideCore may take connections, [by its settings](https://support.apple.com/guide/mac-help/mh11783/mac) for signed programs | Nobody can build here. Sending builds is not affected |
| **macOS 15 and later, local network** | Once, on both sides: for calling a computer of the local network and for Bonjour. [Listening and answering need nothing](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy). It counts for a launch agent too, and needs two entries in `Info.plist` | The builder is not found and does not announce itself, but can still be called by its address. The sender cannot call it, also not by address |
| **Windows** | The firewall, [once for a program at its path](https://learn.microsoft.com/en-us/windows/security/operating-system-security/network-security/windows-firewall/rules). For who is no administrator it blocks **whatever they answer** | It leaves a rule that blocks, and never asks again. Nobody can build here until an administrator takes the rule out. Sending builds needs no answer |
| **Linux** | We found nothing that asks | Where a firewall is on, the port may be closed without a word. [Fedora's desktops](https://src.fedoraproject.org/rpms/firewalld/raw/rawhide/f/FedoraWorkstation.xml) leave ports from 1025 open, its server and [openSUSE](https://doc.opensuse.org/documentation/leap/security/html/book-security/cha-security-firewall.html) do not. Ubuntu's is off as installed |

- **hideCore changes no firewall.** If it can see that it is blocked it says so, with the port and where to allow it. The sure
  sign is that the other computer cannot get through, so the pairing page shows the same there.
- **It is the same feature on all three.** What an administrator does not allow is missing, and the app says so.

## What was not chosen

- **Docker's own builder behind a list:** it gives away the user's images, and lets them be replaced (above).
- **Docker over TCP,** also with TLS. It gives all or nothing, and is one wrong setting away from giving root to
  the network.
- **A password or a code that is typed.** It can be guessed, seen, and used again.
- **Trusting the network at home.** The television is on it too.
- **A server of ours in between.** hideCore has none, and it would be one more to trust.
- **Being recognised by a pair at all times,** by an announcement that changes and that only a paired one can read. The system's
  service puts the computer's name beside it, so whoever listens could follow it all the same. The name alone is enough to find it again.
- **The builder calling the sender,** where a firewall lets nobody in. Then every computer would have to listen, also those that only
  send.
- **Apple's Secure Enclave for the key,** for now. It would hold where a password can be guessed. It needs Swift, or an
  entitlement with a profile, and who opens the login keychain has worse than this key.

## To be tried on a Mac and on Windows

Nothing of this table was run there. It is from the makers' pages.

| macOS | Windows |
|---|---|
| Whether the launch agent reads its key from the login keychain right after a login, and after an update, without a question. By the published source an update of the same signer asks nothing. One report says otherwise for macOS 26.6 | Whether a user without rights makes and uses a key in the security chip without a question, also at login, and how long a signature takes |
| Whether the question for the local network appears for the agent, in hideCore's name, when it calls with an ordinary socket. One report saw the call fail without a question | The firewall's question on Windows 10 and 11, as an administrator and not, after yes, no and no answer, and whether an update asks again |
| Whether a computer can still be called after a no there | Whether being announced and found by Windows' own service needs no rule |
| Whether the firewall asks for the agent, with its settings for signed programs on and off | Whether hideCore can read, without an administrator, that it is blocked |
| buildx's builder at a socket in `~/.hidecore/run` | buildx's builder at a named pipe (`npipe://`) |

## Open

- How machines on another computer fit in. They are not part of this.
