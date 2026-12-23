# M8: hideCore on a Windows computer

What was measured on 2026-12-23 for [ADR 0033](../adr/0033-on-windows-the-box-runs-in-a-wsl-distribution.md),
and what is left for a person to look at before a first release.

## Conditions

A desktop with Windows 11 Pro 26H2 (build 26300), WSL 3.0.5.0, kernel 6.18.58.1, `networkingMode=mirrored`, a
monitor at 239 Hz, and another distribution running beside ours. It was in ordinary use all the while. So these are
development numbers and not benchmark results: the variants took turns, for three rounds where nothing else is said,
and only large differences count. None of them goes on the website.

## Files on a Windows drive

The mount is as WSL makes it, `cache=0x5`. In a container with `node:alpine`, npm's cache in the container, and a
project with express, vite and eslint, 2,032 files:

| | `node_modules` on `C:` | `node_modules` as a hybrid folder |
|---|---|---|
| `npm install --prefer-offline` | 7.2–7.4 s | 2.4–2.5 s |
| `find -size` over it | 1.47–1.59 s | 9–10 ms |
| `eslint --version`, which loads its modules | 1.6–1.7 s | 0.13–0.16 s |

A hybrid folder is on the distribution's own ext4, as a volume is. A volume by itself was not measured, and neither
was a project in a Linux machine.

On `C:`, from a container:

| | |
|---|---|
| `git status`, 4,000 files, index up to date | 0.91–0.92 s |
| `find -size`, 20,000 files, warm | 8.2–8.3 s |
| Writing 512 MB with `fsync`, reading it | 2.2–2.3 s, 1.8 s |

**The first read is Windows Defender's.** 600 new `.js` files each time, one round. Its time was read from Windows'
own counters, and no setting of it was touched:

| Who reads | A file | Defender's processor time |
|---|---|---|
| A container, first | 13.4 ms | 7.1 s of the 8.0 s that it took |
| A container, again | 1.6 ms | 0.1 s |
| A program on Windows, first | 11.6 ms | 7.1 s of 7.0 s |
| A program on Windows, again | 0.08 ms | none |
| A container, after a program on Windows | 1.6 ms | 0.1 s |

So a first `git status` over 4,000 new files took 49 s, and 1.6 ms a file is what is ours.

## The app while nobody uses it

The release build of `7b0e715`, with a container running. The processor cycles of each of the app's threads were read
twice, 20 s apart, with `QueryThreadCycleTime`, and divided by the processor's nominal clock: 100 % is one core. Task
Manager's own numbers are too coarse for this.

| | Processor | Private memory |
|---|---|---|
| Window open, nothing changing | 1.1–1.2 % | |
| Window away, before `7b0e715` | 0.24 % | about 100 MB |
| Window away, since | 0.000 % | 14 MB after one opening, 46 MB after 20 |
| Come at login, no window yet | 0.000 % | |

**With the window open the cost is GPUI's** (0.3.0). Its thread `VSyncProvider` waits for each refresh of the screen
and wakes all windows, also when nothing is to be drawn: two thirds are the main thread's and one third is its own,
each woken some 240 times a second. We draw nothing in that time. At 60 Hz it should be about a quarter, which was not
measured. The cure belongs in GPUI: to wait for a refresh only while a window has something to draw.

**The window takes longer to come back,** as its graphics are made anew: 170–175 ms until it is there and 184–196 ms
until it is drawn, against 10–50 ms before. That stayed so after the app's own windows had been told, while the
window was away, that the display, the settings or the theme had changed. The messages were sent to them by hand:
nothing was really changed.

## Before a first release: to be looked at by a person

Each of these needs a setting of the computer's owner changed, or a login. Nobody has seen them yet.

| Do this | This should be seen |
|---|---|
| Restart the computer with a container running that has `--restart always`, and log in | hideCore's icon in the tray and no window. The container answers by itself. Opened, the window has the container in its list at once |
| Log in without such a container | The icon, asleep. The first `docker ps` takes a few seconds and wakes it |
| Restart Windows Explorer in Task Manager, with hideCore in the tray | The icon comes back by itself, once, and its menu opens |
| Change the taskbar to light, and back to dark | The icon turns dark, and light again, within a second or so. It can be read on both |
| Change the scale to 125 %, 150 % and 200 % | The icon is sharp and as large as its neighbours. The window's text is sharp, and nothing is cut off |
| Put the window on a second display with another scale, close it, open it from the tray | It comes back on that display, in the right size. With the display unplugged, it comes back whole on the first |
| Turn **Animation effects** off while an image is being built | The icon stops moving at once, and shows that hideCore is awake |
| Let the icon go behind the taskbar's arrow, and drag it out | It is there in both places, and keeps moving during a build |
| Download the installer with a browser, and open it | Windows warns of an unknown publisher, and **More info** has **Run anyway**. The guide says the same words |
| Run `docker run -p 0.0.0.0:8080:80 nginx`, and open it from a telephone in the same network | Windows' firewall asks once. Allowed, the page opens |
| Send the computer to sleep for some minutes with a container running | The container answers after waking, and its clock is right |
