set -e
export HOME=/root
sed -i '/^tsflags=nodocs/d' /etc/dnf/dnf.conf
dnf install --assumeyes --setopt=install_weak_deps=False \
    systemd systemd-pam dbus-broker sudo openssh-server ca-certificates curl iproute iputils \
    less nano procps-ng tzdata hostname findutils which tar bash-completion shadow-utils \
    util-linux
dnf clean all
