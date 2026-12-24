# 0025. Licenses are read from what is packaged, and the sources go with each release

- **Status:** Accepted
- **Date:** 2026-12-22

## Context

The app carries more of others than of ours: a Linux kernel with a patch of
hideCore's, Alpine's packages, Docker's static programs, its command line,
Compose and buildx, and the crates in our own programs. In all some 800
programs and libraries. Nearly every license among them asks that its text go
along. The GPL, the LGPL and the MPL ask for the sources too, from whoever
hands the programs on: that they are somewhere on the internet is not enough,
and what is there today may not be next year.

A list kept by hand is wrong after the first update.

## Decision

1. **`hidecore-licenses` makes the list while the package is made,** from what
   the programs say of themselves:

   | What | Who says what is in it | Where the texts come from |
   |---|---|---|
   | Our programs | `cargo tree`, for each target, without what only runs in the build | The crates, and Rust's own list for its library |
   | Go programs | The list of modules in every one, with checksums | Those modules, from Go's proxy, checked |
   | Docker's command line, which has no such list | Its `vendor.mod`, kept to the modules whose names are in the program | The same |
   | Alpine's packages | The database in the image, down to the commit of each recipe | Their sources, checked against the recipe |
   | The kernel | `guest/kernel` | Its sources |

   What none of them says is in `crates/hidecore-licenses/known.toml`: above
   all, which C libraries are inside the static programs.
2. **It answers for every file.** One in the base image or in the app that is
   nobody's ends the build. So does a program without a license, a license that
   SPDX does not have, a static program with C code that `known.toml` does not
   mention, a text that looks like a license we did not expect, and a release of
   Docker other than the one `known.toml` was written for. A crate whose license
   does not go into MIT or Apache-2.0 programs does, too.
3. **It never runs what it downloads.** Alpine's recipes are shell scripts: it
   reads the checksums in them.
4. **The app shows the list,** in Settings, Help, Acknowledgements:
   `licenses.json` in its resources, every text whole.
5. **Every release has `hideCore-<version>-sources.tar` beside the `.dmg`,**
   with the exact sources of what is under the GPL, the LGPL or the MPL: the
   kernel's with our patches, options and build script; Alpine's recipes with
   all they name; glibc, libseccomp and tini, which are inside Docker's static
   programs; and the modules and crates. In the same place, for as long as the
   programs are there: then there is no written offer to keep for three years.
6. **All modules of `dockerd` and `runc` go along, whatever their license.** They
   have glibc, and `runc` libseccomp, linked into them. The LGPL gives whoever
   gets them the right to put in a changed one, and that takes the rest of the
   program.
7. **On Linux every package's folder is read the same way** (`hidecore-licenses
   linux`, [ADR 0029](0029-linux-packages-carry-one-folder.md)), and
   `hideCore-<version>-linux-<processor>-sources.tar` goes beside the packages. It
   has no kernel, which the computer brings, and it has passt, which `pasta` is
   part of: that one we build ourselves.
8. The guest's part is made by the Guest workflow, as the image is, and what it
   fetched is kept with it: a release carries the sources of what was tested.

DejaVu is inside the app on Linux, for a computer without fonts. No file of a package shows it:
`linux.rs` names it.

`guest/kernel/patches/` is under the kernel's license, GPL-2.0-only, and not
under hideCore's.

*Considered:*

- *`cargo-about` and `go-licenses`.* Each knows its own language, and the second
  wants the source tree of a program, not the program. Neither would see a file
  that is nobody's. SPDX's names and texts, and the reading of texts, come from
  the crate that `cargo-about` uses for it.
- *A written offer.* A promise to hand out sources for three years after the last
  copy, kept by one person.
- *Links to the sources.* The archive is what stays when a mirror does not.

## Consequences

- The archive is 603 MB for one processor's guest. The other adds little: the
  same sources, but for what only one of them has. The largest are the kernel
  (149 MB), QEMU (138 MB), and Google's API module for Go, circl and compress
  (140 MB together). GitHub takes files up to 2 GB.
- `licenses.json` is 2.3 MB in the app.
- A new Docker release asks for a look inside its static programs. The file says
  how.
- **Not known for sure:** which of Debian's revisions of glibc 2.41 is in them. The
  programs do not say. The archive has the last one from before the release, and
  says so.
- MPL-2.0 is in our own programs once (`option-ext`). It asks for the sources of
  its own files and for nothing of the rest.
- The first build of a guest fetches 800 MB from kernel.org, Alpine, Debian and
  Go's proxy, most of it kept between builds. Alpine's git server refuses who
  asks for much at once, so its files come one after the other.
- None of this is a lawyer's opinion.
