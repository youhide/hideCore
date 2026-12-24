# Has the hideCore of everyone who is logged in stop and take back what it put
# into their Docker configuration, while its program is still there. Their
# containers, images and volumes stay.
for runtime in /run/user/*; do
    # The user's systemd, or their oxinit, which start hideCore. The message bus beside it
    # may not be there: a small system has none, or only from the next login on.
    [ -S "$runtime/systemd/private" ] || [ -S "$runtime/oxinit/control.sock" ] || continue
    user=$(id -nu "${runtime##*/}" 2>/dev/null) || continue
    home=$(getent passwd "$user" | cut -d: -f6)
    [ -d "$home/.hidecore" ] || continue
    runuser -u "$user" -- env HOME="$home" XDG_RUNTIME_DIR="$runtime" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" \
        /usr/lib/hidecore/bin/hidecore leave || true
done
# What Kubernetes asked for, once: that users' services tell which processors their
# containers get. It holds for those who are logged in until they log out. And that the
# computer's own network bridges stay as they are.
rm -f /etc/modprobe.d/hidecore.conf
given=/etc/systemd/system/user@.service.d/hidecore.conf
if [ -f "$given" ]; then
    rm -f "$given"
    rmdir "${given%/*}" 2>/dev/null || true
    systemctl daemon-reload 2>/dev/null || true
fi
