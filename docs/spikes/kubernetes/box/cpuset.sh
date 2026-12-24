# cpuset.sh: as the administrator, once: the services of this computer's users get the controller cpuset too
set -e
mkdir -p /etc/systemd/system/user@.service.d
printf '[Service]\nDelegate=cpuset\n' > /etc/systemd/system/user@.service.d/hidecore.conf
systemctl daemon-reload
# For the sessions that are open: otherwise it takes a new start of the computer.
for group in /sys/fs/cgroup /sys/fs/cgroup/user.slice /sys/fs/cgroup/user.slice/user-$1.slice; do
    echo +cpuset > $group/cgroup.subtree_control
done
