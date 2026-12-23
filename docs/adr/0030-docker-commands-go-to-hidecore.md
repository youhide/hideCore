# 0030. Docker commands go to hideCore from its first start

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

[ADR 0007](0007-coexist-with-other-engines.md) left Docker's current context alone:
switching was one button on the app's first page, or one command. Who installs
hideCore wants to use it. With 0.1.0 they opened it, saw it running, typed `docker ps`
and talked to the engine they had before. On a computer without Docker the shell did
not even find `docker`: hideCore's was in a folder that the user had to add to the `PATH`.

## Decision

The first `hidecore start`, which opening the app does too, makes `hidecore` the
current Docker context. What was current before is written to
`~/.hidecore/docker-before.json`. While that file is there no start changes the
context again: from then on it is the user's choice.

The context that was current before is given back by **Switch Back** on the app's first
page, by `hidecore leave` (which the packages and Homebrew run before the program goes)
and by `hidecore delete`. If that context is gone, or nobody knows it, Docker goes back
to its default one. If Docker does not use hideCore at that moment, nothing changes, and
the file stays: who went elsewhere is still there after an upgrade.

The same file says which engine the user had. The first page offers to copy from that
one, not from every engine that ever left a folder on the computer.

Where the user's login shell finds no `docker`, or no `hidecore`, the start also adds one
marked line at the end of the file that the shell reads: `~/.zprofile` or bash's on a Mac,
`~/.zshrc` or `~/.bashrc` on Linux, a file of its own for fish. It puts `~/.hidecore/bin`
at the end of the `PATH`, so a `docker` that the user installs comes first. It is written
once: who takes it out does not get it back by itself. The file may also have been put back
from a repository of the user's, so the first page says when terminals find no `docker`, and
has a button that writes the line again. `leave` and `delete` take it out, and the file
is then what it was, byte for byte.

On a Mac that folder also has `docker-credential-osxkeychain`, from Docker's own
releases. Docker's configuration names the program that keeps registry passwords, and an
engine that is removed takes the program along and leaves the name. From then on
`docker pull` fails, for public images too. It is there under the name that Docker Desktop
leaves as well, and at the end of the `PATH`: any other of these names comes first. On Windows it is
`docker-credential-wincred`, with Windows' own store, under both names too.

On Windows nothing is linked, which takes an administrator there. hideCore's folders with
`hidecore` and `docker` go to the end of the user's own `PATH`, once and with a note of what was
put there, and Docker's `config.json` is told of the folders with Compose and buildx where it has
none (`cliPluginsExtraDirs`).

A first start can end before its daemon answers: it was slow, or macOS waited for the user
to allow it in Login Items. So the line and Docker's tools come before the daemon, and the
app finishes the rest (`hidecore set-up`) each time it opens on a daemon that runs, and
when one answers after its start was given up. That starts and wakes nothing.

## Alternatives considered

- **Links in `/usr/local/bin`:** they need a password, and on Apple silicon the folder is
  often not there.
- **Links in Homebrew's folder:** it is Homebrew's, and its own `docker` would then not
  install.
- **`docker` in the Homebrew cask:** the cask would not install where there is one, and the
  download would still have none.
- **Ask at the first start:** a question with one sensible answer.
- **At every start:** it would undo what the user chose since.
- **Take over `/var/run/docker.sock` too:** another engine may own it, and it needs a
  password. It stays something to ask for (ADR 0007).

## Consequences

- An upgrade from 0.1.0 switches too, once: that version kept no such file.
- `DOCKER_HOST` and `DOCKER_CONTEXT` still win over the context, as Docker has it. The start
  says so in a terminal that has one.
- A `config.json` that Docker cannot read is left alone. hideCore starts all the same,
  and says why the context stays.
