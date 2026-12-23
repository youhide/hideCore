# 0022. The app updates by replacing itself, whole, when the user says so

- **Status:** Accepted, and tried on both: see the trial below. Linux: see its own
  section.
- **Date:** 2026-12-22

## Context

hideCore.app holds the window, the daemon, the CLI, the Docker tools and the
guest image. They speak protocols of their own version to each other, so they
can only change together. hideTerm updates itself from GitHub's latest
release, and hideCore is to do the same. Three things are different here:

- An update stops the VM, and with it the containers.
- The daemon is a launch agent that macOS knows by its signature
  ([ADR 0013](0013-the-daemon-is-the-app-s-launch-agent.md)). Replacing files
  inside a registered bundle broke that record for good.
- The data outlives the app: a disk of images and volumes.

## Decision

### Looking

1. The app asks GitHub for the latest release ten seconds after it opens, every
   hour, and after the computer wakes. `updates.check = false` stops that, and
   the menu and Settings can ask at any time. Drafts, prereleases and versions
   that are not newer do not count. Nothing about the user is sent.

### Two steps, each asked for

2. **Download** gets the new version ready and stops nothing: the containers go
   on. It is checked before anybody is asked to stop them:
   - its size and SHA-256, as GitHub gives them with the release;
   - on macOS, that the whole bundle is signed by the team that signed the
     running app, with the same identifier. The checksum tells a broken
     download, and the signature a false one;
   - that it is the version the release said.
3. **Update and Reopen** does the rest. If containers or builds run, the app
   first names them and says that they stop; Docker starts again those with a
   restart policy. It never happens by itself, not even when nothing runs.

### The order

4. a. Check the new bundle once more: it may have waited for days.
   b. Run the old bundle's `hidecore stop`: it powers the VM off, unregisters
      the agent and waits for the daemon to be gone.
   c. **Exchange the two bundles in one step**, the new one under the app's
      name and the old one under the other (`renamex_np` with `RENAME_SWAP`).
   d. Once this app has quit, open the new app, which registers its agent and starts it, as at any
      start. The old one quits, and asks to again every second, for five minutes: macOS
      refuses while a question is on the screen. Then it has the user do it. What waits
      for it does so for ten minutes and tries five times to open the new one. If it
      gives up, `hidecore logs` says so.

   No file inside a bundle is ever replaced, and no registered bundle is
   touched.

5. **At every moment there is a whole app under the app's name.** The new
   bundle is made beside it, on the same disk, written out to the disk before
   the exchange, under a name that is not an app's, so that macOS does not take
   it for a second hideCore. What an interruption leaves behind is removed at the
   next start:

   | It ends | What is there |
   |---|---|
   | while downloading, unpacking or checking | the old app, running |
   | after the stop | the old app; opening it starts everything again |
   | after the exchange | the new app; opening it starts everything again |

   If the stop or the exchange fails, the old daemon is started again and the
   app says what happened.

### Where it cannot

6. An app in a folder the user cannot write, or on a disk without that
   exchange, a development build and a copy that macOS runs from a hidden place
   (one opened from the downloaded image) do not replace themselves. They tell
   of the release and open its page.
7. **An app that Homebrew installed updates itself all the same**, as hideTerm
   does. The cask has to say `auto_updates true`, so that `brew upgrade` leaves
   it alone.

### On Linux

8. **An AppImage replaces itself, in the same order.** The app is then the one
   file that the user downloaded, and what runs is the copy that it made in
   `~/.hidecore/app` ([ADR 0029](0029-linux-packages-carry-one-folder.md)), which
   knows where its file is. The new file is made ready beside the old one; the
   copy's `hidecore stop` ends the service and the engine; the two files are
   exchanged in one step (`renameat2` with `RENAME_EXCHANGE`); the new one is
   opened, and exchanges the copy for its own in one step, too. The file keeps
   its name, also when that has the old version in it.
9. Whether the disk has that exchange is tried with two small files before
   anything is downloaded. Where it has not, where the user cannot write, and
   where the file was moved, the app opens the release's page instead.
10. **A `.deb` or an `.rpm` does not replace itself.** Its files belong to the
    system, and only root and its package manager change them. The app tells of
    the release and opens its page.
11. **An AppImage has no signature that we check. It has GitHub's SHA-256,** from
    the same answer that names the release, over HTTPS. It is compared after the
    download, and again before anything stops.

    | It protects from | It does not protect from |
    |---|---|
    | A download that broke, or was cut short | Somebody who can publish a release of hideCore, or change one: they publish the checksum with it |
    | Somebody on the network, or a server that hands out the file for GitHub, who changes it on the way | GitHub itself, or somebody who has a certificate for it that the computer trusts |
    | A file that changes while it waits | A program that runs as the user: it can change the app itself |

    On a Mac the first two on the right would need our Developer ID as well. On
    Linux a stolen GitHub account is enough. The first download of the AppImage
    rests on the same, but an update also reaches those who got theirs before the
    theft. A signature of our own would close that, with a key to keep and a way to
    replace it: a decision of its own.

### Data, and going back

12. The data folder says which version last used it and the number of its format
   (`~/.hidecore/data.json`). The number changes only when an older hideCore
   could not use the data any more, as when Docker changes its own. **A hideCore
   that finds a larger number does not start**, and says which version it takes:
   an old engine on newer data may damage it. With the same number, going back
   works.
13. A `config.toml` with a setting that an older version does not know stops
   that one too, with the setting's name. It is not changed.

## The trial on a Mac

On 22 December 2026, on the Intel Mac, with two versions signed with the
Developer ID and notarized (0.0.1 and 0.0.2), and a server on the same Mac in
place of GitHub:

| Tried | What happened |
|---|---|
| A download with another checksum | Refused; nothing left behind |
| The waiting bundle changed before the update | Refused; the containers never stopped |
| The app killed with an update waiting | The engine and the containers went on; the next start removed what was left |
| The app killed while the update stopped the engine | 0.0.1 whole under its name, and nothing running. Opened again, Docker answered after 9 s, with the volume and the port as before, and what was left was gone |
| 0.0.1 to 0.0.2, with containers running | Docker answered again 49 s after the click, on a busy Mac. The container with a restart policy came back by itself, with its volume and its port; the other stayed stopped |
| Installed by Homebrew, started through its link and removed | The agent starts through the link. The removal takes the engine, the agent, the app and the link away |

launchd took the new version, signed with the same Developer ID, at the first try.

## Alternatives considered

- **Install while everything runs, and restart later,** as hideTerm: between
  the two, launchd could start a new daemon under the old one's record.
- **Two renames instead of an exchange:** a crash between them leaves no app
  under its name.
- **A helper program that waits for the app to quit:** one more thing that can
  fail out of sight. macOS lets a running app's folder be renamed.
- **Sparkle:** a framework and a feed of its own, to do what these few steps do.
- **A checksum file in the release:** GitHub gives a digest with each file.
- **Replacing only what changed:** see the context.

## Consequences

- `hidecore-update` has the steps and no window. What is the Mac's is behind one
  small interface, so that the order, the interruptions and the failures are
  tested on Linux, against a server of releases on the same machine.
- There is an update only where there is an engine: on Windows the app does not
  look yet.
- The download needs room for the package and for a second bundle, until the
  next start.
- A release must have a file that ends in `-macos-universal.dmg` with
  `hideCore.app` in it, signed with the same Developer ID as the last one, and
  files that end in `-x86_64.AppImage` and `-aarch64.AppImage`, which say in their
  desktop entry which version they are (`X-AppImage-Version`).
- The format number starts at 1 with the first release: earlier versions could
  not read it.
