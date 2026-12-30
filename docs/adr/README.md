# Architecture Decision Records (ADRs)

An ADR records one significant decision: its context, what was decided and what
follows from it. ADRs are never deleted when a decision changes; a new ADR
supersedes the old one, whose status becomes "Superseded by NNNN".

Write an ADR when a decision is hard to undo, or when someone six months from
now will ask "why is it like this?". For example: choosing a core dependency,
moving the boundary between crates, or defining a protocol.

## Index

| No. | Title | Status |
|---|---|---|
| [0001](0001-record-decisions-in-adrs.md) | Record decisions in ADRs | Accepted |
| [0002](0002-gpui-and-the-hideterm-identity.md) | GPUI and hideTerm's visual identity | Accepted |
| [0003](0003-moby-in-the-guest.md) | Run Moby in the guest; forward the Docker API, never reimplement it | Accepted |
| [0004](0004-virtualization-framework-directly.md) | Virtualization.framework directly on macOS | Accepted |
| [0005](0005-one-vm-many-environments.md) | One VM, many environments | Accepted |
| [0006](0006-per-user-daemon-and-helper.md) | A per-user daemon, and a small privileged helper | Accepted |
| [0007](0007-coexist-with-other-engines.md) | Coexist with other Docker engines | Accepted |
| [0008](0008-mit-or-apache-license.md) | MIT or Apache-2.0 license | Accepted |
| [0009](0009-apple-silicon-first.md) | Apple silicon first, Intel supported | Accepted |
| [0010](0010-memory-comes-back-by-stopping.md) | Memory comes back by stopping the VM, not by ballooning | Accepted |
| [0011](0011-the-guest-system-image.md) | The guest system: a read-only EROFS image, with Docker in a system container | Accepted |
| [0012](0012-the-data-disk-is-flushed-with-fsync.md) | The data disk is flushed with fsync, not F_FULLFSYNC | Accepted |
| [0013](0013-the-daemon-is-the-app-s-launch-agent.md) | The daemon is the app's launch agent, through SMAppService | Accepted |
| [0014](0014-other-architectures-through-binfmt-misc.md) | Other architectures through binfmt_misc: Rosetta, then QEMU | Accepted |
| [0015](0015-file-events-reach-containers.md) | File events reach containers through the guest's own kernel | Accepted |
| [0016](0016-migrating-between-docker-engines.md) | Migrating copies between two Docker APIs, volumes through GNU tar | Accepted |
| [0017](0017-hybrid-folders-through-an-oci-runtime.md) | Hybrid folders through an OCI runtime | Accepted |
| [0018](0018-the-app-looks-without-touching.md) | The app reads Docker itself, on a socket that does not count as use | Accepted |
| [0019](0019-every-stream-has-its-own-flow-control.md) | Every stream to the guest has its own flow control | Accepted |
| [0020](0020-the-agent-reads-volumes-and-images.md) | The guest's agent reads the files of volumes and images | Accepted |
| [0021](0021-local-domains-are-names-under-localhost.md) | Local domains are names under `.localhost`, routed by the daemon | Accepted |
| [0022](0022-the-app-replaces-itself-whole.md) | The app updates by replacing itself, whole, when the user says so | Accepted |
| [0023](0023-linux-machines.md) | Linux machines: whole distributions in system containers | Accepted |
| [0024](0024-on-a-share-the-owner-is-whoever-asks.md) | On a share the owner is whoever asks, by a patch to the guest's kernel | Accepted |
| [0025](0025-licenses-are-read-from-what-is-packaged.md) | Licenses are read from what is packaged, and the sources go with each release | Accepted |
| [0026](0026-memory-is-shown-by-who-holds-it.md) | Memory is shown by who holds it, and what nobody holds is shown too | Accepted |
| [0027](0027-local-https-is-asked-for-and-limited-to-our-names.md) | Local HTTPS is asked for, and can only speak for our own names | Accepted |
| [0028](0028-on-linux-a-box-of-namespaces-takes-the-vm-s-place.md) | On Linux a box of namespaces takes the VM's place | Accepted |
| [0029](0029-linux-packages-carry-one-folder.md) | Linux packages carry one folder, and the AppImage puts it in the user's | Accepted |
| [0030](0030-docker-commands-go-to-hidecore.md) | Docker commands go to hideCore from its first start | Accepted |
| [0031](0031-on-linux-a-machine-has-ids-of-its-own.md) | On Linux a machine has IDs of its own, and the user's only with a folder | Accepted |
| [0032](0032-the-engine-trusts-what-the-user-added.md) | The engine trusts the certificates that the user's computer was given | Accepted |
| [0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md) | On Windows the box runs in a WSL distribution of our own | Accepted |
| [0034](0034-docker-s-usual-socket-leads-to-hidecore-when-asked.md) | Docker's usual socket leads to hideCore when the user asks | Withdrawn |
| [0035](0035-hidecore-starts-at-login-unless-told-not-to.md) | hideCore starts at login, unless told not to | Accepted |
| [0036](0036-runc-stays-the-oci-runtime.md) | runc stays the OCI runtime | Accepted |
| [0037](0037-a-snapshot-is-a-clone-of-the-machine-s-files.md) | A snapshot is a clone of the machine's files, on a disk that can clone | Accepted |
| [0039](0039-remote-engines-through-the-user-s-ssh.md) | Remote engines through the user's own ssh | Proposed |
| [0040](0040-linux-programs-have-windows-of-the-computer-s.md) | Linux programs have windows of the computer's | Withdrawn |
| [0041](0041-virtual-machines-in-containers-and-machines.md) | Virtual machines run in containers and machines where the processor allows it | Accepted |
| [0042](0042-hideos-is-a-machine-light-or-whole.md) | hideOS is one more system for a machine, light or whole | Withdrawn |
| [0043](0043-who-starts-hidecored-on-linux.md) | Who starts hidecored on Linux: systemd, oxinit, or another | Accepted |
| [0044](0044-a-volume-is-copied-by-the-guest-s-own-tar.md) | A volume is copied by the guest's own tar, without an image | Accepted |
| [0045](0045-the-user-s-other-computers.md) | The user's other computers: paired by hand, and for builds unless told otherwise | Withdrawn |
| [0046](0046-usb-devices-by-the-system-s-own-way.md) | Linux gets serial ports, and no other USB devices | Accepted for serial ports, the rest dropped |
| [0047](0047-folders-on-a-windows-drive-keep-no-linux-owners.md) | Folders on a Windows drive keep no Linux owners, and a database goes into a volume | Accepted |
| [0048](0048-docker-s-usual-pipe-on-windows-when-asked.md) | On Windows hideCore listens on Docker's usual pipe too, when asked | Proposed |
| [0049](0049-notifications.md) | Notifications follow one pattern in hideCore, hideTerm and hideGit | Accepted |
| [0050](0050-whole-hideos-on-linux-and-windows-through-kvm.md) | A whole hideOS on Linux and Windows runs in QEMU, with KVM | Withdrawn |
| [0051](0051-a-volume-s-snapshot-is-taken-while-its-containers-stand-still.md) | A volume's snapshot is taken while its containers stand still | Accepted |

## Template

Copy it to `NNNN-short-title.md`, using the next free number:

```markdown
# NNNN. Title

- **Status:** Proposed | Accepted | Superseded by NNNN
- **Date:** YYYY-MM-DD

## Context

What problem exists and which forces are at play.

## Decision

What was decided, in one or two direct sentences.

## Alternatives considered

What else was evaluated and why it was not chosen.

## Consequences

What becomes easier, what becomes harder, and what needs watching.
```
