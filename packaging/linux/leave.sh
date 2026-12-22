# Has the hideCore of everyone who is logged in stop and take back what it put
# into their Docker configuration, while its program is still there. Their
# containers, images and volumes stay.
for runtime in /run/user/*; do
    [ -S "$runtime/bus" ] || continue
    user=$(id -nu "${runtime##*/}" 2>/dev/null) || continue
    home=$(getent passwd "$user" | cut -d: -f6)
    [ -d "$home/.hidecore" ] || continue
    runuser -u "$user" -- env HOME="$home" XDG_RUNTIME_DIR="$runtime" \
        DBUS_SESSION_BUS_ADDRESS="unix:path=$runtime/bus" \
        /usr/lib/hidecore/bin/hidecore leave || true
done
