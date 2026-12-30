# 0022. The app updates by replacing itself, whole, when the user says so

- **Status:** Accepted, and tried on both: see the trial below. Linux and Windows: see
  their own sections.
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
3. **Restart Now** does the rest. If containers or builds run, the app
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

### On Windows

12. **The installer replaces the app.** Windows lets nobody replace a program that runs, and what
    is installed is also in the registry, for Windows to remove. So what is downloaded is the release's
    installer ([ADR 0033](0033-on-windows-the-box-runs-in-a-wsl-distribution.md), 9). It waits as
    `hideCore-update.exe` beside hideCore's folder. **Restart Now** starts it, without a window and
    without questions, after the same question of ours.
13. The installer then does what steps 4b to 4d do elsewhere: it has the installed `hidecore stop
    --for-update` end the app, the engine and the daemon, puts the files in place, and opens the new
    app. **There is no exchange in one step.** An installer that fails after the stop takes back what it
    did, and opens the old app again. One that is ended by force, or a computer that loses its power
    in those seconds, may leave a hideCore with files of both: the installer, opened by hand, puts it right.
    The data is not touched by any of it. What the installer did is in `~/.hidecore/logs/update.log`.
14. **It is checked by GitHub's SHA-256,** after the download and again before it starts, and by the
    version in its file. What point 11 says of that holds here too, as long as the installer has no
    signature. With one, the update is to compare it with that of the app, as on a Mac.
15. Only a hideCore that the installer put there updates itself: `unins000.exe` is beside it.

*Considered:* unpacking a new folder beside the old one and exchanging them once hideCore has stopped, as
elsewhere. What Windows knows of the installed hideCore would stay the old one's, and the removal would
work from a list of files that are not there.

### Data, and going back

16. The data folder says which version last used it and the number of its format
   (`~/.hidecore/data.json`). The number changes only when an older hideCore
   could not use the data any more, as when Docker changes its own. **A hideCore
   that finds a larger number does not start**, and says which version it takes:
   an old engine on newer data may damage it. With the same number, going back
   works.
17. **An older version passes over the settings that only a newer one knows.** Each
   version writes the names of all its settings into `data.json`, with its own
   number, and an older one leaves that list there. A setting that is on the list
   and that it does not know itself does nothing, stays in the file, and is named
   in the log, in `hidecore status` and in Settings. Everything else that is wrong
   stays an error, with the file, the line and the name: a mistake in typing, for
   it is on nobody's list, and a value that only the newer version knows for a
   setting that both have, for nobody can say what to do in its place.

   A `data.json` without a list is from 0.6.0 or older, which wrote none and drops
   the one it finds. Then every setting that is not known is an error, as it always
   was for those versions themselves: they do not start. So this helps from the
   first version with a list on, when going back to one that has it too.

   *Considered:* to pass over whatever is not known once a newer version was there.
   It needs no list, but a mistake in typing would do nothing from then on, for as
   long as the user stays with the older version.
18. The other way there is no such surprise: **a version takes every setting that
   an older one took.** One that has no use any more is still read. A test holds
   all of them since 0.1.0, and nothing is taken out of it.
19. **Nothing is stopped for settings that are wrong.** Whatever is about to stop a
   daemon to start one reads the file first, with the daemon's own code:
   `hidecore start` in the place of an older version, `hidecore restart`, **Apply**
   in Settings, and an update before the new app takes its place. The update says
   what is wrong and goes on waiting. On a Mac that code also knows how many
   processors and how much memory a VM may have.
20. A daemon that finds the file wrong when it starts, as at a login, ends for good:
   nobody can put it right by trying again. systemd is told so with an exit status
   (78, `RestartPreventExitStatus=`). launchd and oxinit know no such status and
   leave alone only what ended well, so for them it ends well. The app and
   `hidecore status` read the file themselves where no daemon answers, and give the
   reason; at a login the app comes with its item for that.

### An update that fails

21. **The app that comes back says why.** The one that began the update may be gone by
   then, so what it knows is in a file, `~/.hidecore/unfinished-update`: the version that
   was there and the one that was wanted, written before anything stops, and the reason,
   once there is one. The app reads it when it opens and says "hideCore X could not be
   installed" with the reason, or, without one, that the update did not finish: then a
   computer went off, or a program was ended by force. That stays, also when the app is
   closed and opened, until the user closes the line or a new version is in place. **Try
   Again** may find no network, and then the way to press it once more is still there.
   After more than one that was cut, the version to come from stays the first one, so that
   the whole release is brought again.

   | | Who writes the reason | When the file goes |
   |---|---|---|
   | macOS, Linux | The app: it lives until the new version is in place, and that is one step | Once the new version is in place |
   | Windows | The installer, which ends the app. If the app is still there, it does | When the installer is done. Until then a hideCore that already has the new number may be a part of each version, and says so too |

   An installer that somebody opens by hand writes nothing: it has pages of its own for
   that. If it ends well, it takes the file away. A file about another version than the one
   that runs says nothing and goes.

   What the installer wrote down of itself is not read for this: its words are Inno
   Setup's, and change.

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

## The trial on Windows

On 23 December 2026, on Windows 11 with WSL 3, with real installers of three versions, in a folder of
their own, a small Linux machine running, and a server on the same computer in place of GitHub:

| Tried | What happened |
|---|---|
| **Install**, then **Restart Now** | The installer was loaded and checked. The question named the machine that would stop |
| The update | The app closed after 1 s, the new one was open after 5 s and its daemon after 6 s. The machine ran again by itself. What had waited was gone |
| An installer that may not write one of the files | It took back what it did and opened the old app after 3.5 s. The engine and the machine came back, and the app offered the version again |
| Removing it | The folder, the entry in Windows' list and Docker's context were gone, and the `PATH` was as before. The data was there |

On 24 December 2026, with installers of two versions that say why they fail (point 21):

| Tried | What happened |
|---|---|
| A daemon that does not answer, so that nothing stops | After 8 s the old app was back and said that the installed one did not stop, with what `hidecore stop` had said |
| A file of the app that another program holds | The installer tried for half a minute and took back what it did. The old app said that the files could not be put in place |
| The installer ended by force in the middle | The window's program was the new one and others were not. Opened, it said that the update did not finish. The installer, opened by hand, put it right, and nothing was said any more |
| An installer opened by hand that fails | The file stayed as it was |
| **Try Again** | The release was downloaded and ready, without another question |

Not tried: a computer that loses its power in the middle, and a failure on a Mac or on Linux with a real app.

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
- The download needs room for the package and for a second bundle, until the
  next start.
- A release must have a file that ends in `-macos-universal.dmg` with
  `hideCore.app` in it, signed with the same Developer ID as the last one, and
  files that end in `-x86_64.AppImage` and `-aarch64.AppImage`, which say in their
  desktop entry which version they are (`X-AppImage-Version`). For Windows it needs one that ends in
  `-windows-x86_64-setup.exe`, with the version in its file.
- The format number starts at 1 with the first release: earlier versions could
  not read it.
