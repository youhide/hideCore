#!/usr/bin/env bash
# Tries the sockets for windows of Linux programs (ADR 0040) with real desktops, in a
# container without a screen: KDE's, sway and GNOME's come, go and come again.
# Needs Docker, and downloads some 500 MB the first time.
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=hidecore-check-desktop
docker build -t "$IMAGE" - <<'EOF'
FROM registry.fedoraproject.org/fedora:45
RUN dnf install -y --setopt=install_weak_deps=False kwin mutter sway dbus-daemon \
    mesa-dri-drivers && dnf clean all && useradd -u 1000 ana
EOF

test=$(cargo test -p hidecore-daemon --no-run --message-format=json 2>/dev/null |
    sed -n 's/.*"executable":"\([^"]*hidecored-[^"]*\)".*/\1/p' | tail -1)

for desktop in "kwin_wayland --virtual" "sway -c /dev/null" \
    "mutter --headless --wayland --no-x11 --virtual-monitor 1280x800"; do
    echo "== ${desktop%% *}"
    # KWin and sway take a higher priority, and end where they may not.
    docker run --rm --network none --user 1000 --cap-add SYS_NICE \
        --security-opt seccomp=unconfined --tmpfs /run/user/1000:mode=0700,uid=1000 \
        -e XDG_RUNTIME_DIR=/run/user/1000 -e LIBGL_ALWAYS_SOFTWARE=1 \
        -e WLR_BACKENDS=headless -e WLR_RENDERER=pixman -e DESKTOP="$desktop" \
        -v "$test:/test:ro" "$IMAGE" \
        dbus-run-session -- /test --ignored --exact desktop::tests::a_desktop_comes_and_goes
done
