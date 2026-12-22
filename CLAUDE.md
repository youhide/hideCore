# hideCore: notes for Claude

A Docker and Linux-machine platform in Rust, for macOS, Linux and Windows:
free, open source, native and fast. Read
`docs/ARCHITECTURE.md`, `docs/ROADMAP.md`, `docs/BENCHMARKS.md` and the ADRs in
`docs/adr/` before changing anything large.

## The owner's rules

- Commit and push straight to `main`. No branches, no pull requests.
- Never sign anything as Claude: no `Co-Authored-By`, no session links, no
  attribution in commits, tags, releases or comments.
- Commit as the owner (the identity already configured in git).
- Everything in the repository is in English: code, docs, commit messages.
  Talk to the owner in Brazilian Portuguese.
- The repository is public: describe hideCore's features on their own
  terms. Name another product only where the feature needs it (coexisting,
  migrating, benchmarks), never as the model or the bar.
- Use the latest version of every dependency and action: check with
  `cargo search` or the action's tags before adding one.
- Decide what comes next yourself and keep going; do not hand the owner a
  menu of options.
- The bar is "the only engine the owner needs on their M5". Performance claims need
  numbers from `docs/BENCHMARKS.md`.

## Sibling project

hideTerm (`../hideTerm`, github.com/youhide/hideTerm) sets the conventions:
the UI stack (GPUI, pinned to the same exact version), the visual identity, the
website, the ADR format, signing and releasing. Read its `CLAUDE.md`, including
"GPUI facts learned the hard way", before writing UI code. Do not copy GPL code
from anywhere, and nothing from OrbStack.

## Machines

- **Intel MacBook Pro 2018** (i7-8750H, 16 GB, macOS 15): the development Mac.
  It has a Touch Bar; see hideTerm's notes on closing windows.
- **M5 Mac:** the reference for benchmarks and acceptance. Rosetta exists only
  there.

## Checks before every push

```bash
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
scripts/check-linux.sh
```

`scripts/check-linux.sh` runs clippy and the tests for Linux in a container:
the guest agent is Linux-only, so the Mac's own clippy never sees it. CI runs the same on Linux and Windows only. Do not add a macOS job: a macOS
runner costs ten times a Linux one, and hosted macOS runners cannot run
Virtualization.framework anyway. macOS is checked on the Macs before pushing.
After a change to the agent or to the box that takes the VM's place on Linux,
`scripts/check-box.sh` tries it on a running hideCore there (ADR 0028).
After a change to `hidecore-client`, `scripts/check-docker-client.sh [TEST…]`
runs its tests against a real Docker engine, in a container: no CI does.
`unsafe_code` is denied in the workspace; only
`crates/hidecore-platform/src/macos/` (the framework's Objective-C calls) and
`crates/hidecore-guest/src/sys.rs` (namespaces, and a child's parent-death
signal) allow it.

## Signing

Anything that creates a VM needs the `com.apple.security.virtualization`
entitlement. Development builds are signed ad hoc with it; releases use the
same Developer ID and notarization as hideTerm. `codesign` must run in the
owner's Terminal panel after they unlock the login keychain: the agent's own
shell runs in another security session, where it fails with
`errSecInternalComponent`.

## Website

`site/` is published at every push that changes it. Its pictures are the app's
own, never a terminal's: `scripts/pictures.sh FOLDER` runs example projects and
machines and lets the app draw itself, then `scripts/build-site-images.sh
FOLDER` puts them in the site. Look at each before publishing: no user name and
no private path may be in one.

## Releasing

1. Bump `version` in the root `Cargo.toml`, run the checks, commit, push, and
   wait for the Guest workflow: a release carries the guest it built and booted
   for both processors (`scripts/fetch-guest.sh`), never a local one.
2. On the Mac, run `scripts/release.sh` in the Terminal panel, after the owner
   unlocks the login keychain there (`security unlock-keychain`). It builds the
   universal app, signs everything in it (Docker's tools too) with hideTerm's
   Developer ID, notarizes and staples the app and the `.dmg`, puts them in a
   draft release and pushes the tag. `--draft` stops before the tag. The notary
   key is the team's App Store Connect API key, named in `scripts/release.env`
   (kept out of git).
3. The tag starts `release.yml`, on Linux runners: it builds the `.deb`, `.rpm`
   and AppImage for both processors, adds them and `SHA256SUMS` to the draft and
   publishes it. If one fails, only the draft is there. Started by hand, it
   builds the packages and publishes nothing: do that before a version whose
   packaging changed.
4. The `hidecore` cask lives in `youhide/homebrew-tap`; its `update.yml` moves
   it to the new version on its own, within six hours. Do not run it by hand.
   Before it removes the app it runs `hidecore leave`.

Windows has no engine to release yet.
`SIGN_IDENTITY=- scripts/package-macos.sh VERSION GUEST_DIR` makes the package
without the key; never open that app here: it has the real identifier.

## Facts learned the hard way

Results and numbers: `docs/spikes/`.

- Every binary that creates a VM must be signed with the virtualization
  entitlement, or `start` fails. `.cargo/config.toml` makes
  `scripts/run-signed.sh` the runner, so `cargo run` and `cargo test` sign
  ad hoc before running.
- Virtualization.framework objects live on the dispatch queue that created
  them; every call goes through that queue (`OnQueue` in `macos/vm.rs`).
- On Intel, the traditional memory balloon inflates inside the guest but
  returns nothing to macOS: the VM process keeps every page the guest ever
  touched, as dirty memory, until the VM stops. Memory comes back by stopping
  the VM (ADR 0010).
- Saving a VM's state does not exist on Intel: the method is missing, and
  calling it raises an Objective-C exception. Every framework call goes
  through `guarded` in `macos/vm.rs`; an uncaught exception aborts the
  process.
- Test memory with incompressible data: zero pages cost macOS almost nothing
  and hide the real cost.
- ext4 mounted with `discard` on a sparse raw image does shrink the image on
  APFS: deleting a file in the guest gives the space back at once. What ext4
  has yet to tell when the VM powers off is lost: the agent runs `fstrim` once
  a day. Its journal stays on the Mac at full size, so it is 128 MB.
- Pausing takes 8–20 ms and resuming about 1 ms; the guest's clock must be
  set after a resume.
- The guest kernel is built up from `allnoconfig` (`guest/kernel/`): about
  ten minutes from scratch in OrbStack on the Intel Mac; the Guest workflow
  caches it by its configuration. `guest/check-docker.sh` runs Moby's own
  check; `defconfig` lacked 13 options Docker requires.
- Linux 6.18 keeps iptables behind `NETFILTER_XTABLES_LEGACY`,
  `IP_NF_IPTABLES_LEGACY` and `IP6_NF_IPTABLES_LEGACY`; Docker still needs
  them.
- `guest/boot-test.sh` boots either architecture in QEMU (q35, virt with
  GICv3): the only way to boot arm64 without Apple silicon.
- serde_json cannot put a `u128` in an internally tagged enum.
- The `hvc0` console starts too late to show the start of the boot: read the
  kernel's log with the agent's `KernelLog` (the spike writes
  `target/spike/kernel.log`; `SPIKE_KERNEL_ARGS="initcall_debug
  log_buf_len=8M"` times every initcall).
- Other builds often run on the Intel Mac: compare timings by alternating
  the variants, and take benchmark numbers only with the Mac idle.
- Never pipe a build into `tail` without `set -o pipefail`: the failure is
  swallowed and the old output looks new.
- `allnoconfig` turns off visible options that default to on: EROFS hides
  behind `MISC_FILESYSTEMS`, and `INOTIFY_USER`, `TUN` and
  `NF_CT_NETLINK` had to be listed. Look at the guest's console after a
  change: Docker's warnings name what is missing.
- After `unshare(CLONE_NEWPID)` the kernel refuses the process new threads:
  the environment launcher waits on one thread, with a runtime built before
  the unshare (ADR 0011).
- `F_FULLFSYNC` on the data disk made every container start 1.5 s slower:
  the data disk uses `fsync` (ADR 0012).
- `hidecored --guest guest/out/x86_64` (signed through
  `scripts/run-signed.sh`) serves `~/.hidecore/run/docker.sock`, with the
  terminal's permissions. `scripts/bundle.sh guest/out/x86_64` builds
  `target/release/hideCore.app`, whose `Contents/MacOS/hidecore start` runs
  the daemon and creates the `hidecore` Docker context. Opening the app does
  the same. That app has no launch agent: only a release does (ADR 0013).
  `CARGO_TARGET_DIR` moves `target/`.
- A launch agent loaded with `launchctl` cannot read an external disk, not
  even its own binary there: macOS asks for that permission in an app's
  name, and such an agent has none. Through `SMAppService` the app is
  responsible (ADR 0013): macOS asks once, on screen, and remembers. A
  container that hangs on a bind mount may be waiting on that question.
- macOS asks one such question at a time, for all apps: while hideCore's was on
  the screen unanswered, containers and builds in OrbStack hung on the external
  disk too, also after it was restarted. Look at the screen first.
- `VZLinuxRosettaDirectoryShare` does not exist on Intel: calling it panics
  with "class could not be found". Look the class up first
  (`macos::rosetta()`).
- `driver_async_probe=virtio-pci` names the guest's disks in any order (the
  data disk became `vda`): the disks are probed one after the other.
- One vsock connection nobody reads on the Mac freezes all the others of the
  VM: Virtualization.framework stops emptying the shared queue. Streams go
  through `hidecore-stream` (ADR 0019); anything new on vsock must always be
  read at once.
- vsock refuses what comes while a listener's queue is full, where TCP would keep
  it waiting, and the crate's queue is 128: the agent listens with 4,096
  (`agent.rs`). A burst of 3,000 connections to a port gets through.
- FSEvents flags add up over a file's recent history: a `chmod` is reported
  as a modification too. Compare what the file is like, not the flags
  (`files.rs`).
- Apple's virtio-fs server names the caller as every file's owner, and Linux
  keeps that answer for the next caller. Our kernel has a patch for it, the
  mount option `caller_owns` (ADR 0024). `guest/kernel/patches/` applies
  without fuzz: check it at every new kernel.
- FUSE goes by the Mac's last answer for a name for one second. What must not
  be that old has to ask again: file events through an exclusive lookup
  (`events.rs`), bind mounts through kernel patch 0003.
- On macOS a port is free only if both `0.0.0.0` and `127.0.0.1` can be bound,
  with `SO_REUSEADDR`: each alone misses a listener on the other (`ports.rs`).
- `inotifywait -r` adds new folders only on `IN_CREATE`: it never follows a
  folder created on the Mac. Test hot reload with chokidar.
- macOS refuses a user's program the ports below 1024 on `127.0.0.1` and
  `::1`, but not on every address together. A private low port is bound there,
  held to `lo0`, and what came to another address is dropped (`ports.rs`).
- launchd runs a registered agent only with the signature it registered:
  another signature fails with `EX_CONFIG` (`needs LWCR update` in
  `launchctl print`), and the record macOS then makes anew can lose its app:
  no start works under that identifier again (ADR 0013). So never register
  an ad hoc build. Read `log show` for `smd`, `backgroundtaskmanagementd` and
  `xpcproxy`.
- macOS asks for a password (certificate trust, for one) only for a program of the
  graphical session. From ssh, or a terminal that a background program owns, the call
  fails at once: "no user interaction was possible". `launchctl managername` says
  `Aqua` or `Background`. So the app asks, not the command line.
- `SPIKE_RUN="cmd args"` runs a command in the spike's
  guest.
- In edition 2024 a temporary inside `format!` is dropped before the call it is
  an argument of: `read_link(format!("/proc/self/fd/{}", open()?.as_raw_fd()))`
  reads a closed descriptor. Bind the file to a `let` first.
- SVG filters run in 8-bit linear light: a dark gradient that goes through one jumps
  three or four shades at a time, and shows bands. Only the icon's shadow is filtered,
  from a tile of its own, as in hideTerm and hideGit; a test looks at the result.
- A second window closes through `chrome::close`: on a Mac with a Touch Bar it has to
  leave the screen first and be removed a moment later, outside GPUI's update.
- An SVG or PNG icon of the website that changes gets a new file name: browsers keep the
  old one.

## Not verified yet

- Anything on Apple silicon: boot, the balloon, saving and restoring,
  Rosetta. The M5 only runs finished builds; it is never used for spikes.
- NAT networking with corporate VPNs.

## Next

See `docs/ROADMAP.md`. M0 lacks only the baseline numbers, which the owner
takes on both Macs (`bench/README.md`). M1 and M2 are done: Docker, the
launch agent, the context, ports, bind mounts, the CLI and other
architectures. The desktop app (M4) is built, and Linux machines (M6)
run on the Intel Mac, in the app, by name and over `ssh`. The first signed release is what
comes next: the M5 runs hideCore only once it is a complete app (menus,
dashboard, updates), so the cold start within a second (2.1–2.5 s on Intel)
and Rosetta are checked there.
