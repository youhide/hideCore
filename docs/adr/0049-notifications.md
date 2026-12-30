# 0049. Notifications follow one pattern in hideCore, hideTerm and hideGit

- **Status:** Accepted
- **Date:** 2026-12-25

## Context

hideCore says what is wrong only inside its window. With the window closed, which is how it
runs most of the time, nobody hears that a container fell or that the disk is nearly full.

hideTerm and hideGit already send notifications, each in its own way. The three are used
together on one computer, and what is alike in them should behave alike.

## Decision

One pattern for the three apps:

1. A notification comes under the app's own name and icon on macOS, Windows and Linux.
2. It comes only while the user is not looking at what it is about: the window has the focus and
   shows that very thing. Anything else is told, also with the app in front.
3. The title says what happened, in a few words. The body says which one, then details.
4. A click brings the app to the front and opens what it is about. If that is gone, it opens the
   nearest that is left: for a removed container, the list of containers.
5. A burst is one summary. The first three within ten seconds come at once, and the rest are held
   and become one that counts them. While it goes on, the wait doubles, up to a minute.
6. Text from elsewhere, such as a container's name, is never read as markup. Control characters
   and Unicode's direction marks are taken out. A title has up to 120 characters, a body 500.
7. Settings has a **Notifications** page: one switch per kind, **Play a sound**, and **Send
   Test Notification**, which sends one at once, whatever the window shows.
8. Sending never holds up the window. A failure is only logged.

What hideCore tells of, each with its switch, all on:

| Kind | When | A click opens |
| --- | --- | --- |
| A container fell | It ended with an error, and nobody stopped it | Its logs |
| The disk is nearly full | Once, and again only after there was room; also when Docker is paused to keep data safe | Settings, the disk |
| Docker stopped answering | It could not start, or ended by itself | The dashboard |
| A new version is ready | Once per version | The update |
| A long task ended | It took ten seconds or more, such as an image that was pulled or a machine that was made, and the user did not stop it | The page of its kind |

- **Who fell** is taken from Docker's events, not from its list: the list has only what a program
  ended with, and one that was stopped may end with any code. The events say first who was told
  to end. A container that somebody follows in a terminal, as with `docker run` or `docker compose
  up`, is not told of: it is seen there. Nor are Kubernetes' pods, which come and go as it sees
  fit.
- A container that falls again and again is told of once, until it has not fallen for five minutes.
- **Why the engine does not run** the daemon says itself, in its status: a client that is slow sees
  only the newest state, and could not tell an engine that was stopped from one that ended. When
  the daemon is gone without having stopped its engine, the app waits 15 seconds before it says so:
  the system starts it again.
- Another computer's Docker, which the app can show too, is not followed for this.

The app sends them, not the daemon: on macOS a notification belongs to an app with a bundle,
and a click has to reach the window. The app runs in the menu bar or tray while its window is
closed. Who quits it hears nothing, as with any other app.

### How they are sent

As hideTerm does, each system by its own interface:

- **macOS:** `UNUserNotificationCenter`, with a delegate of ours that is told of the click, and
  that has a notification shown and heard with the app in front too. Never outside an app bundle:
  it ends such a program.
- **Windows:** a toast, under an identity that hideCore registers with its name and icon. hideGit
  tried this on a real Windows 11: its name and icon, the sound on and off, and a click with the
  window behind another, minimised, or minutes later from the notification centre.
- **Linux:** the desktop's notification service, through `notify-rust`. The body is escaped only
  for a service that reads markup.

What a notification is about goes with it as a tag that no other run of the app has. Otherwise a
click on one left from yesterday would open something else.

## Alternatives considered

- **GPUI's own notifications:** they have clicks, and a tag that replaces an earlier one. They set
  no sound on macOS and ask Windows for silence. The app cannot play one beside it: that would
  sound also while the system holds notifications back.
- **`notify-rust` everywhere:** on macOS it goes through an interface that Apple has deprecated, or
  through a newer one that is still a preview there and asks twice a second whether the
  notification is still shown.

## Consequences

- On Wayland a click opens the right thing, but the desktop may only mark the window instead of
  raising it.
- macOS asks for permission at the first notification, not at the first start.
- Each kind has to be tried on a real macOS, Windows and Linux: that sending returned no error
  does not say that anything appeared, or under which name.
