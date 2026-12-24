#!/bin/sh
# box.sh CGROUP ARGUMENTS…: a shell in Docker's environment of the box, in this cgroup
# of its own. From the computer, as its user, without root. The cluster's has to end in
# `.scope`, or k3s takes dockerd into its own.
export XDG_RUNTIME_DIR=/run/user/$(id -u) DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$(id -u)/bus
box=/sys/fs/cgroup/user.slice/user-$(id -u).slice/user@$(id -u).service/app.slice/hidecore.service/box/environments/docker
if [ -z "$SCOPED" ]; then export SCOPED=1; exec systemd-run --user --scope --quiet "$0" "$@"; fi
pid=$(pgrep -x dockerd | head -1); to=$1; shift
mkdir -p $box/$to; echo $$ > $box/$to/cgroup.procs
exec nsenter -t "$pid" -U -n -m -p -C -- /bin/sh "$@"
