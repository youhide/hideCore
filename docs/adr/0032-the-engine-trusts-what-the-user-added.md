# 0032. The engine trusts the certificates that the user's computer was given

- **Status:** Accepted. Built for macOS, Linux and Windows; on a Mac it is still to be tried.
- **Date:** 2026-12-23

## Context

Some networks open TLS on its way: a company's gateway, an antivirus, a filter at a school.
They sign every site anew with a CA of their own, which the computer was told to trust. A
registry inside a company often has a certificate of such a CA too. The browser and `curl`
work there. In hideCore every pull fails:

```text
tls: failed to verify certificate: x509: certificate signed by unknown authority
```

The engine has a system of its own, with Mozilla's 118 roots, and does not know what the
computer knows. The user cannot add anything either: that system is read-only (ADR 0011).

Two programs in it speak TLS to the outside: `dockerd`, for pulls, pushes, `docker login`,
builds and the systems of Linux machines; and the `git` that a build starts. The agent gets
one system by itself, without TLS and by its signature. hideCore's updates are not affected: the app asks the computer's own verifier.

### What was tried

Docker 29.10.1 with exactly our system's roots, on a network that replaces certificates, and
that network's CA given to it in several ways:

| The CA is | Pull | `FROM` in a build | `ADD https://…` |
| --- | --- | --- | --- |
| nowhere | fails | fails | fails |
| added to the system's file while the engine runs, also after `SIGHUP` | fails | not tried | not tried |
| in the system's file when the engine starts | works | works | works |
| in `/etc/docker/certs.d/_default`, put there while it runs | works | works, unless it failed for that registry before: then only after a restart | fails |

So Go reads the system's file once, and `certs.d` covers registries but not the rest of a
build. Only the file, at the engine's start, covers everything.

On Linux a computer's whole list is not what its user added. Next to our 118 roots:

| The package `ca-certificates` of | Has that we do not | Lacks |
| --- | --- | --- |
| Debian 12 (20230311+deb12u1) | 49 | 25 |
| Debian 13 (20250419+deb13u1) | 40 | 10 |
| Ubuntu 26.04 (20261130ubuntu0.26.04.1) | 0 | 6 |

The 40 and 49 are what an older list still has. To take the whole list over would make the
engine trust them again.

## Decision

1. **The engine trusts its own roots, and those that were added to the computer** by its user
   or whoever manages it. Never the rest of the computer's list, so that an old system does
   not bring back what our list has dropped. The computer's list never takes one of ours away.
2. **hideCore only reads.** It adds nothing to the keychain or to a trust store, changes
   nothing there, and asks for no password.
3. **On a Mac, added** is a certificate with trust settings of the user or of the
   administrator, where a device's management puts its own too. macOS's own roots are neither.
   One counts only if those settings trust it as a root, for TLS, and for every host. One that
   is trusted for a single host, or for mail, is left out: the engine cannot keep such a
   limit. The user's settings come before the administrator's, as macOS has it, and a
   certificate that is marked never to be trusted is left out.
4. **On Linux, added** is a certificate in the folder that the system has for it, and also in
   the list that the system made of it:

   | | Folder |
   | --- | --- |
   | Debian, Ubuntu, Alpine | `/usr/local/share/ca-certificates` |
   | Fedora and its relatives | `/etc/pki/ca-trust/source/anchors` |
   | Arch | `/etc/ca-certificates/trust-source/anchors` |
   | openSUSE | `/etc/pki/trust/anchors` |

   A file in the folder that is not in the list is not trusted by the computer yet, nor by us.

   **On Windows, added** is a certificate among the *Trusted Root Certification Authorities* that the
   user, an administrator or a company put there. Windows keeps these in stores of their own, and
   each is read by itself: the user's, the computer's, those of a policy for either, and that of a
   company's directory. The roots of Microsoft's program are in another store, `AuthRoot`, which is
   not read. Windows comes with some of Microsoft's own in the computer's store all the same: what
   Microsoft's list of its program has, or is one of the six that are still good, is left out there.
   Of the rest one counts if Windows itself takes it for a root, for TLS, now. So the uses that it was
   limited to count, and so does Windows' list of what is never to be trusted. The network is not
   asked.
5. **Only good ones.** One that has expired, that is not valid yet, or that cannot be read is
   left out. One that may not sign others stays: it speaks for itself alone, as that of a
   registry which signed its own. hideCore's own CA of ADR 0027, which is for browsers, is to be
   left out once there is one.
6. **They are read at every start of the engine,** which is also when it wakes from its sleep,
   while the VM or the box comes up, so that nobody waits for it. The daemon hands them to the
   agent over the control connection before Docker starts: they do not fit on the kernel's
   command line, which only says that they come. Docker's environment waits for them, ten
   seconds at most, and adds them to its copy of the system's list, which is in memory. The
   image stays as it is, and nothing is kept on the data disk: what the computer stops trusting
   is gone at the next start. If they cannot be read, the log says so and Docker starts without.
7. **A change while the engine runs waits for the next start.** To apply it at once would
   restart Docker, and with it the containers. `hidecore status` and Settings compare when
   they are looked at, and say that a restart takes the change up. Settings has the button
   already.
8. **A container gets nothing.** Its programs have their image's roots, as everywhere. So
   `RUN apt-get install` over HTTPS in a build still fails on such a network, until the
   Dockerfile adds the CA, and so do the programs in a container. The guide says how, with the
   file as a build's secret or a mount. The same goes for what a Linux machine installs: its
   system comes through the agent and works, but Fedora, Arch and Alpine then get their
   programs over HTTPS, and making one fails at that step. Whether a machine should be given
   the CAs is a question of its own, left open here.
9. **It is on, and it is seen.** `hidecore status` and Settings name the CAs that the engine
   trusts beyond its own. A switch in Settings, and `[certificates] from_computer` in
   `config.toml`, turns it off.
10. **What Docker has for single registries comes along,** in the same way: the files of
    `~/.docker/certs.d/REGISTRY/`, a CA to trust for that registry alone (`.crt`), or a
    certificate to show it (`.cert`) with its key (`.key`). On Linux also those of
    `/etc/docker/certs.d`, where the computer's own Docker has them; the user's come first. A
    certificate without its key, as where only root may read that, is left out with it, since
    Docker refuses the whole registry otherwise.

### What it means for security

- **Who has the key of such a CA can put anything in an image** that is pulled by its tag, on a
  network that they control. They can already do so with every download and every page of this
  computer, programs included: that is what its trust means. The engine only stops being the
  exception. An image named by its digest is checked by the digest, whoever carried it.
- **Nobody should gain a way in.** To add a CA to a computer takes its password, root or its
  management, and the agent's file is not in any container. A container that was given a
  folder of the computer writes there as the user, never as root, so it cannot write to the
  folders of point 4. That a container with the user's home cannot change a Mac's trust
  settings either is to be tried, below.
- **A CA made for development counts too,** such as one of `mkcert`, if the user made the
  computer trust it. Its key lies in the user's home. Who can read it there can already
  pretend to be any site to the browser.
- **What crosses to the engine is public,** except for the keys of point 10, which are there for
  registries that ask for them. They stay in memory. The names of certificates may say who the
  user works for. A container with `--privileged` can read all of it.
- The input comes from the user's own computer, but the agent parses it as if it did not: with
  a limit on size and number.

## Alternatives considered

- **`certs.d` only,** with the added CAs under `_default`. No restart for a pull, but no `ADD` over HTTPS, no `git`, nothing for the
  agent, and a build remembers its failure. Two ways side by side would work for a pull and not
  for the build after it, which is harder to understand than one restart.
- **The computer's whole list in the place of ours.** Simpler to say, but see the 40 roots
  above, and an old Mac would keep the engine from sites that need a new root.
- **Ask the user for a file.** The computer has the answer already, and who works on such a
  network often does not know that it is one. For a
  registry's CA that the computer does not trust there is point 10.
- **Turn verification off,** for a registry or for all: what people do today, and the worst of
  all, since it trusts everybody.
- **Send the engine's TLS through the computer's verifier,** as the app does. `dockerd` has no
  place for that, and a proxy of ours in between would open TLS itself.
- **Put the CAs into containers by themselves.** It would change what runs without a word, no
  two images look for roots in the same place, and Java, Node and Python have lists of their
  own. An image that works here would fail elsewhere.

## Consequences

- On such a network the first pull works, with nothing to do.
- A new CA needs a restart of the engine. It happens by itself at the next login or sleep.
- The folders of point 4 are a list to keep. A system that is not in it adds nothing.
- `rustls-native-certs`, which we have through `ureq`, reads a Mac's trust settings but does not
  look at a host they are limited to, and mixes in macOS's own. So point 3 has code of its own
  (`crates/hidecore-platform/src/macos/trust.rs`).
- **Still to try on a Mac:** that the launch agent reads the trust settings
  with no question on the screen; that a CA from a device's management shows in the
  administrator's; that writing files in the home folder cannot change them; and how long
  reading takes, against the cold start's second.
- **On Windows** reading takes 3 ms, and 30 ms the first time (Windows 11, 2026-12-23). Of 13 in the
  computer's store there, 10 were in Microsoft's list, two had ended in 1999, and one was added, by a game's
  program: for TLS, and with no right to sign others. The rules were tried with certificates in memory.
  A pull from a registry whose CA only Windows knows is still to be tried.
- **Tried on Linux,** Ubuntu 26.04, with a registry whose CA only the computer knows. Pull, push,
  `FROM` and `ADD https://…` fail before it is added and work after the engine's next start; the
  same with the CA in `~/.docker/certs.d`, and with a registry that asks for a certificate. The
  folders and lists of point 4 were looked at in Fedora 45, AlmaLinux 9, Arch and openSUSE.
