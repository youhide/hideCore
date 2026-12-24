# 0045. The user's other computers: paired by hand, and for builds unless told otherwise

- **Status:** Proposed. Nothing of it is built. It is the security that the feature has to have, written
  before its code.
- **Date:** 2026-12-24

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
- **Off again** closes the port and every connection at once. Pairs are kept, and Remove takes them away.
- An update never turns it on.

### 2. Being found

- **A computer tells its name only while its user has the pairing page open,** for a few minutes at most. The name of a
  computer is often that of a person.
- Otherwise it announces only what a paired one can recognise and nobody else can follow from one network to the next.
- What is found is a hint. Who it is, only the key says.

### 3. Pairing

- **Each hideCore has a key of its own,** made when this is first turned on. Pairing is each learning the other's.
- **Both show the same six digits, and both users say that they match.** One side alone cannot pair.
- **The digits are made of both keys and of a random number from each side, to which each is bound before it sees the
  other's.** Digits made of the keys alone would not do: who stands in between tries a million keys in
  seconds and finds some that show the same. Bound first, they have one try in a million, and the user sees that it
  failed.
- Three failed tries end the pairing page. It never opens by itself, and a request from the network opens no window: else
  whoever asks often enough gets a yes.
- **Pairing goes one way at a time.** That the laptop may build on the desktop does not let the desktop do
  anything on the laptop.

### 4. The connection

- **TLS 1.3 only, with both keys, by `rustls`,** which hideCore has already. No protocol of our own, no
  certificate authority, no password, and no way to carry on without it.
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
- **It is limited** in processors, memory and disk, so that nobody's build stops the computer of another.
- Commands on the computer from its machines (`host-exec`), hideCore's settings, updates and the pairs themselves are
  never within reach, with either.

### 6. The other way round

Who sends a build trusts the computer that does it:

- **It sees the project's files, the secrets given to the build and the logins of registries that it needs.** The app
  says so where a computer is chosen for builds.
- **The image that comes back is that computer's word.** So a build goes only where the user chose. If that computer is
  away it runs here. It never goes to another.
- Its answers have limits, as in ADR 0039: no list or line without an end, and nothing that it says is opened or run.

### 7. Where the key is

- **In the system's own keeper of secrets:** the Keychain, Windows' data protection, the keyring on Linux. A container with the
  whole home folder can read a file in `~/.hidecore`. With the key in one, a bad container on one computer would have
  them all. Where Linux has no keyring, the user is told, and may choose a file.
- The way in for `docker --context` is a socket of the user's alone in `~/.hidecore/run`, or a pipe on Windows. On Linux
  sockets in a shared folder answer, so there it has to be outside of what containers can be given.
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

## What was not chosen

- **Docker over TCP,** also with TLS. It gives all or nothing, and is one wrong setting away from giving root to
  the network.
- **A password or a code that is typed.** It can be guessed, seen, and used again.
- **Trusting the network at home.** The television is on it too.
- **A server of ours in between.** hideCore has none, and it would be one more to trust.

## Open

- Whether Docker's builder can be given alone, without the rest of its API, and what it then lacks.
- Whether the keepers of secrets can be used by a program that starts with the computer, without a question each time.
- What macOS and Windows ask when a program listens on the network, and what works when the user says no.
- How machines on another computer fit in. They are not part of this.
