# Changed copies of other projects' crates

- `gpui_platform_linux` 0.3.0, from crates.io (Apache-2.0). One change, in
  `src/linux/x11/window.rs`: without a compositor, the X11 window takes the
  screen's own visual instead of a transparent one. Mesa's software Vulkan up to
  at least 23.2 (Ubuntu 22.04) sends 24-bit pictures to a 32-bit window, the X
  server refuses them, and the window stays black. Drop the copy when a GPUI
  release no longer needs it.
