# Remote engines: ways to a Docker on another computer

The trials behind [ADR 0039](../adr/0039-remote-engines-through-the-user-s-ssh.md). The scripts are
in [`remote-engines/`](remote-engines/), with a prototype that is no part of hideCore.

## Conditions

2026-12-23, one Linux container (Ubuntu 24.04, kernel 6.18, 4 processors, root) with both ends in
it: a user `far` with Docker 29.10.1 behind OpenSSH 9.6, and a user `near` with the same `ssh`.
Eleven containers ran, two images were there. The kernel has no `netem`, so `slow-link.py` stands
between the two: it adds the delay, limits both ways to 20 Mbit/s together for all connections,
and can go silent. It acts on TCP's bytes, not on packets: no loss, and no slow start.

These numbers compare ways with each other. They are not benchmark results, and nothing here ran
on a Mac, on Windows or over a real network.

## One request, by the way there

`GET /containers/json?all=1`, 17 kB, the median of 7. Docker itself takes 45 ms of each.

| Round trip | An `ssh` for each (Docker's own way) | `dial-stdio` on a shared connection | Forwarded socket | The same, one HTTP connection kept |
|---|---|---|---|---|
| 0 ms | 278 ms | 83 ms | 57 ms | 53 ms |
| 50 ms | 674 ms | 214 ms | 159 ms | 107 ms |
| 100 ms | 1169 ms | 368 ms | 259 ms | 157 ms |
| 200 ms | 2174 ms | 666 ms | 461 ms | 257 ms |

Until the forwarded socket is there, once: 154, 466, 812 and 1514 ms.

An SSH library in Rust (russh 0.67.1, Apache-2.0) at 100 ms: 637 ms to connect with a plain key,
then 258–262 ms for each request, as the forwarded socket.

## Docker's own commands

At 100 ms, with a context over `ssh://` and with one for the forwarded socket, once each:

| Command | `ssh://` | New connections | Socket |
|---|---|---|---|
| `docker ps` | 1301 ms | 1 | 379 ms |
| `docker compose ls` | 1284 ms | 1 | 360 ms |
| `docker inspect` | 1239 ms | 1 | 336 ms |
| `docker exec web-1 true` | 2645 ms | 2 | 816 ms |
| `docker logs --tail 10` | 1346 ms | 1 | 435 ms |
| `docker build`, 5 MB of new context, twice | 16.9 s, 16.9 s | not counted | 7.0 s, 7.0 s |

`docker exec -it` over `ssh://` had a terminal that answered.

## hideCore's live picture over the socket

`prototype first`: `live.rs` as it is, with a stand-in for the daemon's control socket.

| | 0 ms | 100 ms | 200 ms |
|---|---|---|---|
| Connected, and Docker answers | 247 ms | 1029 ms | 1926 ms |
| The four lists | 136 ms | 1345 ms | 2545 ms |
| Stop, until it shows | 129 ms | 972 ms | 1772 ms |
| Start, until it shows | 278 ms | 1023 ms | 1831 ms |
| A log: first line, 10,000 lines | 81, 430 ms | 627, 975 ms | 1232, 1593 ms |
| Activity of 11: first numbers, then every | 2.8, 2.1 s | 9.9, 4.3 s | 16.9, 6.5 s |

The app itself ran on it too, in Xvfb, and showed projects, containers, images, volumes and
activity. Nothing on the screen said that it was another computer, and Activity gave the far
side's memory as "on this computer".

## Bytes, and asking for several things at once

`bytes.py`, at 100 ms. Up and down are the encrypted bytes of a whole connection.

| | Up | Down | Time |
|---|---|---|---|
| The connection itself | 3,415 | 3,511 | |
| Nothing for 10 s, with a sign of life asked every 5 s | 3,519 | 3,567 | |
| The four lists, one after the other | 4,519 | 23,711 | 939 ms |
| The four lists at once | 4,447 | 23,783 | 293 ms |
| The same, compressed (`-C`) | 4,447 | 17,399 | 281 ms |
| One look at 11 containers, one after the other | 6,951 | 25,471 | 2317 ms |
| One look at 11 containers, all at once | 6,627 | 25,559 | 259 ms |
| Docker's stream of one container, 8 s | 3,663 | 20,363 | |
| Ten thousand lines of a log | 3,975 | 869,795 | 560 ms |
| The same, compressed | 3,999 | 511,367 | 413 ms |
| The last thousand lines | 3,687 | 87,635 | 241 ms |

## When the link goes

`life.sh`, at 100 ms, with a sign of life asked after 5 s of silence and given up after two:

| The link | What was seen |
|---|---|
| Silent for 8 s | Nothing: the same connection went on. |
| Silent for 40 s, from second 5 | Lost at 15.7 s, 10.7 s later. Two attempts of 10 s each failed; connected 1 s after the link was back. Four connections in all. |
| Ended by the server, which refused for 25 s | Lost at once. Attempts after 1, 2, 4, 8 and 16 s; back 7 s after the server was. |
| Ended for good | Five attempts in the next 32 s, then one each minute at most. |

An engine that takes a request and never answers, behind a connection that lives, is not noticed:
`live.rs` waited without a word.

## What `ssh` asks, without a terminal

`questions.sh`, with `SSH_ASKPASS` and `SSH_ASKPASS_REQUIRE=force`. The program gets the question
as its argument, and `ssh` reads the answer from its output.

| | What came |
|---|---|
| An unknown host | The whole question, with the fingerprint, ending in `(yes/no/[fingerprint])?`. "yes" wrote it to `known_hosts`; no answer ended with "Host key verification failed." |
| The same with `BatchMode=yes` | No question. It failed. |
| A changed key | **No question at all**, with "yes" ready. It failed. |
| A passphrase | `Enter passphrase for key '…':`. A wrong one was asked for three times; none ended it. |
| A one-time code (PAM, after a key) | `(far@127.0.0.1) Verification code:`. `ssh` puts the parenthesis before what the server says. |
| More on the same connection | No question. A new connection asked again: Docker's own way would ask for a code at each command. |
| A jump host with the same key | Two questions with the same words. With an agent that had the key, none. |
| An unknown jump host that the user's file accepts by itself (`accept-new`) | **Accepted without a word**, also with `-o StrictHostKeyChecking=ask`: that holds for the last host only. |
| Without `SSH_ASKPASS_REQUIRE`, with `DISPLAY` and no terminal | Worked too, for an `ssh` older than 8.4. |

For the code a second `sshd` had `UsePAM yes`, `AuthenticationMethods publickey,keyboard-interactive`
and `libpam-google-authenticator`. Its banner reached `ssh`'s error output with its escape codes as
they were; with `LogLevel=ERROR` it did not.

## A connection beside the user's settings

`settings.sh`, for a host with `LocalForward`, `RemoteCommand`, `RequestTTY` and `ControlMaster auto`
in the user's file. With them as they were, no tunnel: a port was taken already. A connection with a
control socket of its own, `ClearAllForwardings=yes` and `RemoteCommand=none` took none of them, and
got its forward afterwards through `-O forward`. That has to be asked with `-F none`, or the user's
forwards would be asked for too. Both sockets had mode 0600. `-O cancel` leaves the socket's file. After
`kill -9` the control socket stays, and the next `ssh` refuses to share until it is removed.

`one-connection.py`: one `ssh` runs [`find-socket.sh`](remote-engines/find-socket.sh) there, which names the
socket and then waits for the end of its input. Docker answered 1249 ms after the start at 100 ms.
When the program that started it was killed, `ssh` ended.

## Other engines, and what went wrong

| | |
|---|---|
| Docker 20.10.24, API 1.41 | The live picture showed its container. |
| Podman 4.9.3 as another user, API 1.41 | The same, and `docker -H ssh://host/path/podman.sock ps`. Only lists were tried. |
| No `docker` on the far side's `PATH` | `dial-stdio` ends with 127. |
| A user who may not use Docker | `dial-stdio` says "permission denied". A forwarded socket says only "open failed": the reason needs a question of its own. |
| A server with `AllowStreamLocalForwarding no` | `ssh` starts and the socket is there. Each connection to it is closed. |
| A host that begins with `-`, or has a `;` in it | Refused by `ssh`, after a `--`. Nothing ran. |

## A server that means harm

`hostile.py`, against `live.rs` with 3.5 GB of address space:

- **A list that never ends** took all of it, again and again.
- **An event that never ends** ended the program: "memory allocation of 4289986560 bytes failed".
- An engine that never answers: nothing was shown, and nothing said why.
- Names such as `$(touch pwned)`, `../../../etc/passwd`, one with a right-to-left mark and one of 100,000
  letters came through as they are. A shell is refused for such a name already.

## Docker's contexts

`docker context create` takes `ssh://user@host:port/path/of.sock`, and refuses a password in it and any
name that does not match `^[a-zA-Z0-9][a-zA-Z0-9_.+-]+$`. A field of our own in `Metadata` stayed
through `docker context update`. With a path, Docker's command runs `docker --host=unix:///path system
dial-stdio` there.

## Not tried

macOS, on either side. Windows. A key in hardware, and the question to touch it. Rootless Docker. A
company's `ssh` with GSSAPI or certificates. A real network, with loss, and a real laptop that sleeps:
the link only went silent. More than eleven containers. The pieces as one: the prototype
kept its connection with a plain `ssh -N -L`, and `one-connection.py` tried the rest apart. Podman beyond its lists. A bind mount: both ends
had the same disk here, so the trial said nothing.

## The code itself, 2026-12-24

The tests of `hidecore-client` (`remote`, `context`) ran against OpenSSH 9.6 and Docker 29.10.1, both on the
computer that connected, without a delay. The app was used by hand there, under X11:

- A server that `ssh` did not know was refused. The terminal's `ssh` asked, and after a yes and the way back to
  the app the server was added without another click.
- Projects, containers, images, volumes, networks, builds, details and logs came. Nothing offered to change anything.
- With `sshd` ended, the lists stayed, dimmed, with the reason. They came back after "Try Now".
- With another host key, it did not connect, and said why.
- Switched off, removed, or with the app killed by `kill -9`: no `ssh` was left.

Then the same with doing things there:

- A volume was deleted, a container started, and a shell opened in it with `xterm`.
- While an image was pulled on one server, another was chosen. The pull went on, with a line at the foot. It failed, as
  it was made to, and the line said on which server. Its `ssh` ended then.
- Quitting asked about a pull on a server, with this computer in the window.
- With `sshd` killed during a pull, that failed, and the lists had no buttons any more.
- In the tests: a deletion in two parts went on after the server was turned away from; an answer that was lost was not asked
  for again, and was said to be unknown.

Then `ssh`'s questions, with OpenSSH 9.6. In the tests:

- An unknown key was asked for, with settings of the user's that accept anything, and at a jump host. A changed one was
  refused without a question.
- A wrong passphrase was asked for again, and the right one let in. It was in no program's arguments or
  environment, and in no file of the connection's.
- A closed question sent the server no password. A caller without the word was hung up on.
- After the server went away, the app's own next attempt asked nobody.

And by hand in the app, under X11:

- An unknown key, then a passphrase, wrong and right, then the containers. The same with a server that takes only
  passwords, and with one whose PAM asks, which was added in Settings.
- The passphrase was found once in the app's memory while it was typed, and not at all after it was given.
- With `sshd` killed, the app said that `ssh` has something to ask, and did not try by itself.
- Escape closed a question. "Connect in a Terminal" closed it too, and the terminal asked the same.
- A changed key: only "Try Now" was offered.

On macOS 15, with OpenSSH 9.9 and a server in a container: an unknown key, a wrong passphrase, the right one, then the
lists, with the app itself as the program that `ssh` calls. Both pages were looked at.

Not tried of the questions: the signed app opened by Finder, VoiceOver, a password followed by a one-time code, a hardware key's touch, the AppImage as
the program that `ssh` calls, and other versions of OpenSSH.

### An `ssh` for each connection, as on Windows

On Linux the tests with a real `sshd` and Docker run both ways, except those about questions that this way
does not ask. More for this one:

- Forty questions one after the other needed at most four more logins, and twenty at once had each its own answer.
- 12 MB went there and came back whole, with the byte that begins the end of a connection in every seventh place.
- Each line of a log was there within half a second. Whoever left it ended it over there too.
- With a password or a passphrase nothing was sent, and the state said why. Without `docker` over there, too.

Then the same code built for Windows, with Microsoft's OpenSSH 10.0p2 (`ssh.exe`), in Wine 9 on Linux, against an `sshd`
on the same computer. The program was in a folder with a space in its name:

| | |
|---|---|
| First time, with the question about the key answered at once | 1.2 s |
| Next time | 0.7 s |
| 30 questions, one by one | 26 to 39 ms each |
| 20 at once | 0.44 s |
| 20 MB from there | 0.9 s |
| 20 MB to there | 16 s |

- `ssh.exe` alone needed 13 to 14 s for the same 20 MB, from a file and from a pipe, so that is its own time, or Wine's.
- It asked through our program, and wrote `known_hosts`. A changed key was refused without a question.
- With `sshd` killed, the app's side knew at once, tried again after 1, 2 and 4 s, and was back. `ssh.exe` said "Unknown error" for a
  refused connection there, once out of two times.
- With our program killed, all of its `ssh.exe` were gone. Its folder went with the next start.
- Two tests of the pipes fail in Wine, which lets two programs take one name. Windows does not.

A real Windows was not tried: its own `ssh.exe`, its agent, the app as the program that `ssh.exe` calls, sleep.

### Over a slow link

`examples/far.rs` looks as the app does. The link had 50 ms each way and 20 Mbit/s, between two programs on one
computer. The engine had 13 containers, 11 of them running. "Before" is the code of steps 1 to 6. Each number is the
range of three runs, in ms:

| | Before | Now | Now, without the delay |
|---|---|---|---|
| Connected | 1,355 | 1,349–1,376 | 215 |
| The containers, from then on | 1,668–1,752 | 1,010–1,048 | 385 |
| The history of builds, from then on | 1,120–1,208 (81) | 602–605 (60) | 18 (60) |
| Activity's first numbers | 5,550 | 1,565–1,570 | 538 |
| One look at 11 containers | 2,300 | 420–430 | 10–14 |
| 5,000 lines of a build | 957 | 428–436 | 23 |

"Without the delay" is one run. The engine had let go of 21 old builds between the two. Three things made the difference:

- Lists and numbers are asked for at once, the numbers eight at a time.
- Docker's version is asked for once for each connection. It was asked before every request.
- BuildKit may send 1 MB before we say that it came, and not 64 KB.

Between two looks are five seconds, so 11 containers cost a request each in that time.

By hand in the app, under X11, over the same link:

- Activity showed the 11 containers of the server, and "of 16.9 GB on nas". The page stayed when this computer was
  chosen, and when the server was again.
- With the link frozen, the numbers stayed, dimmed, under "Connecting again". Once it moved, and the server was chosen
  again, they were new, with new curves.

In the tests: with `sshd` ended no look came, and the first one afterwards said that it begins anew. An engine that answers
"not found" where BuildKit would be, as Podman is said to, is known not to tell of builds.

Not tried of the rest: two computers with a network between them, sleep, Podman and rootless Docker in the app, a registry
with a login, Fish or another unusual shell on the server for the terminal's command.

## To repeat it

As root, on a Linux computer that is thrown away, with `dockerd`, `openssh-server` and Python:

```sh
cd docs/spikes/remote-engines
./lab.sh up /tmp/lab 50 20      # 50 ms each way, 20 Mbit/s
su near -c "python3 $PWD/ways.py slow"
cargo build -p hidecore-client --example far
su near -c "$PWD/../../../target/debug/examples/far ssh://slow"
cargo build --manifest-path prototype/Cargo.toml --target-dir ../../../target/prototype
./life.sh /tmp/lab ../../../target/prototype/debug/remote-engine-prototype
./lab.sh down /tmp/lab
```

`near` has to be able to read the scripts, and for `bytes.py` and `cli.sh` the link's log,
`/tmp/lab/link.log`.
