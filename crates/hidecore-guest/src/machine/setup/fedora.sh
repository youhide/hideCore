set -e
export HOME=/root
sed -i '/^tsflags=nodocs/d' /etc/dnf/dnf.conf
echo "hidecore: Asking which programs there are"
dnf install --assumeyes --setopt=install_weak_deps=False \
    systemd systemd-pam dbus-broker sudo openssh-server openssh-clients ca-certificates curl iproute iputils \
    less nano procps-ng tzdata hostname findutils which tar bash-completion shadow-utils \
    util-linux
dnf clean all
