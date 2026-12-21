# hideCore: notes for Claude

A Docker and Linux-machine platform in Rust, for macOS, Linux and Windows: the
free, open-source, cross-platform answer to OrbStack. Read
`docs/ARCHITECTURE.md`, `docs/ROADMAP.md`, `docs/BENCHMARKS.md` and the ADRs in
`docs/adr/` before changing anything large.

## The owner's rules

- Commit and push straight to `main`. No branches, no pull requests.
- Never sign anything as Claude: no `Co-Authored-By`, no session links, no
  attribution in commits, tags, releases or comments.
- Commit as the owner (the identity already configured in git).
- Everything in the repository is in English: code, docs, commit messages.
  Talk to the owner in Brazilian Portuguese.
- Use the latest version of every dependency and action: check with
  `cargo search` or the action's tags before adding one.
- Decide what comes next yourself and keep going; do not hand the owner a
  menu of options.
- The bar is "replaces OrbStack on the owner's M5". Performance claims need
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
```

CI runs the same on Linux and Windows only. Do not add a macOS job: a macOS
runner costs ten times a Linux one, and hosted macOS runners cannot run
Virtualization.framework anyway. macOS is checked on the Macs before pushing.
`unsafe_code` is denied in the workspace; only
`crates/hidecore-platform/src/macos/` allows it.

## Signing

Anything that creates a VM needs the `com.apple.security.virtualization`
entitlement. Development builds are signed ad hoc with it; releases use the
same Developer ID and notarization as hideTerm. `codesign` must run in the
owner's Terminal panel after they unlock the login keychain: the agent's own
shell runs in another security session, where it fails with
`errSecInternalComponent`.

## Releasing

Exactly as hideTerm (read its `CLAUDE.md`, "Releasing", and copy its
`scripts/release.sh`, `scripts/package-*.sh`, `release.yml` and `update.rs`
when M3 gets there): the macOS app is built, signed with the same Developer ID,
notarized and drafted from the Mac; the tag's workflow builds Linux and
Windows only and publishes; the `hidecore` cask lives in `youhide/homebrew-tap`
and its `update.yml` moves it to new versions on its own schedule. The app
updates itself from GitHub's latest release, as hideTerm does.

## Facts learned the hard way

(Nothing yet. Add what the spikes teach, as hideTerm's `CLAUDE.md` does.)

## Not verified yet

- Whether discards inside the guest shrink the data disk on the Mac.
- How much memory the balloon really returns to macOS, and how fast.
- How long resuming a paused VM takes.
- How to make Mac file changes visible to inotify in the guest.
- NAT networking with corporate VPNs.

## Next

See `docs/ROADMAP.md`. M0 lacks only the baseline numbers, which the owner
takes on both Macs (`bench/README.md`). Then the M1 spike: boot a Linux VM
with Virtualization.framework from Rust.
