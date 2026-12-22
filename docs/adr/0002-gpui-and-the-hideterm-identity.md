# 0002. GPUI and hideTerm's visual identity

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

hideCore needs a desktop app and a menu-bar item on macOS, Linux and Windows.
It belongs to the same family as hideTerm, which already chose GPUI
(hideTerm's ADR 0002) and has a recognizable look: Dracula and Alucard by
default, interface colors derived from the theme, a purple-to-pink accent.

## Decision

Build `hidecore-ui` on GPUI, pinned to the same exact version as hideTerm
(`=0.3.0` today) and upgraded together with it. Follow hideTerm's visual
identity in the app, the icon and the website:

- Dark and light themes from the same palettes (Dracula, Alucard), following
  the system.
- Interface colors derived from the theme as hideTerm does
  (`background.mix(foreground, ratio)`): sidebar 0.045, card 0.06, hover 0.11,
  border 0.16, faint text 0.38, muted text 0.62; the accent is palette color 4.
  hideCore keeps these in one theme module from the first line of UI code,
  instead of repeating them per view.
- Inter for interface text and JetBrains Mono for code, on the website.
- An icon from the same family ([`assets/icons/hidecore.svg`](../../assets/icons/hidecore.svg)):
  hideTerm's rounded square with the graphite gradient, holding a honeycomb
  of three hexagonal cells (the containers and machines), filled with a cyan
  to purple gradient (`#8be9fd` to `#bd93f9`) at rising strength; the front
  cell holds a green (`#50fa7b`) core. No terminal motif: hideCore is not a
  terminal. The two apps read as siblings, not as the same app.

The menu-bar item uses `tray-icon`, since GPUI has no tray support. On Linux
`tray-icon` would bring GTK and libappindicator into every package. There the item
is `ksni`'s, which speaks the tray's own D-Bus protocol over the library that GPUI
uses for D-Bus already. Both show the same menu, written once.

## Alternatives considered

- **Native toolkits per platform** (AppKit, WinUI, GTK): three apps to write and
  keep in step.
- **Tauri or a web view:** at odds with a light, native app.
- **egui:** quick, but far from a polished desktop look.

## Consequences

- Code and lessons move between hideTerm and hideCore. A shared crate for the
  theme comes when both apps use the same code, not before.
- GPUI is pre-1.0 and breaks its API between releases: upgrades are deliberate,
  in a commit of their own, ideally in both apps at once.
- The UI holds no logic of its own: that is in the daemon and in
  `hidecore-client`, which the CLI uses too
  ([ADR 0018](0018-the-app-looks-without-touching.md)), so GPUI's risk is
  limited to `hidecore-ui`.
