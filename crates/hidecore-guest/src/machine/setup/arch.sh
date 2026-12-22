set -e
export HOME=/root
sed -i '/^NoExtract/d' /etc/pacman.conf
# There is no key of its own yet to trust the packagers' with.
echo "hidecore: Making its keys"
pacman-key --init
if [ -e /usr/share/pacman/keyrings/archlinuxarm.gpg ]; then
    pacman-key --populate archlinuxarm
    # A computer's system: its root has a password that everybody knows, and a
    # kernel that no machine needs, whose files are left out already.
    passwd --lock root
    kernel=$(pacman --query --quiet | grep -E '^(linux-aarch64|linux-firmware.*|mkinitcpio.*)$')
    pacman --remove --noconfirm $kernel
    # As in Arch's own image: it needs Landlock, which the VM's kernel has not.
    sed -i 's/^#\(DisableSandboxFilesystem\)$/\1/' /etc/pacman.conf
else
    pacman-key --populate
fi
echo "hidecore: Getting the programs"
pacman --sync --refresh --sysupgrade --needed --noconfirm \
    systemd dbus sudo openssh ca-certificates curl iproute2 iputils less nano procps-ng \
    tzdata inetutils which bash-completion
rm -f /var/cache/pacman/pkg/*
