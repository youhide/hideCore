set -e
export HOME=/root
sed -i '/^NoExtract/d' /etc/pacman.conf
# The image has no key of its own to trust the packagers' with.
pacman-key --init
pacman-key --populate
pacman --sync --refresh --sysupgrade --needed --noconfirm \
    systemd dbus sudo openssh ca-certificates curl iproute2 iputils less nano procps-ng \
    tzdata inetutils which bash-completion
rm -f /var/cache/pacman/pkg/*
