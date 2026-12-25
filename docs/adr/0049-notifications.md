# 0049. Notifications follow one pattern in hideCore, hideTerm and hideGit

- **Status:** Proposed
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
5. A burst is one summary: more than three at once are counted, not listed.
6. Text from elsewhere, such as a container's name, is cleaned, limited in length and never
   read as markup.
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
| A long task ended | A machine was made or an image pulled, with the window not in front | The machine or image |

A container that falls again and again is told of once, until it has stayed up for a while.

The app sends them, not the daemon: on macOS a notification belongs to an app with a bundle,
and a click has to reach the window. The app runs in the menu bar or tray while its window is
closed. Who quits it hears nothing, as with any other app.

## Open

Which way to send them. Neither one that is at hand does all of the above:

- GPUI has its own, with clicks and with a tag that replaces an earlier one, but it sets no
  sound on macOS and asks Windows for silence. The app cannot play one beside it: that would
  sound also while the system holds notifications back.
- `notify-rust`, which hideTerm and hideGit use, plays the sound. On macOS it goes through an
  interface that Apple has deprecated, or through a newer one that is still a preview there.

The three apps should end up with the same one.

## Consequences

- macOS asks for permission at the first notification, not at the first start.
- Each kind has to be tried on a real macOS, Windows and Linux: that sending returned no error
  does not say that anything appeared, or under which name.
