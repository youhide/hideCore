# Debian and Ubuntu. Their images leave out manuals and keep no downloads, as is
# right for a container.
set -e
export DEBIAN_FRONTEND=noninteractive HOME=/root
rm -f /etc/dpkg/dpkg.cfg.d/excludes
rm -f /etc/apt/apt.conf.d/docker-clean /etc/apt/apt.conf.d/docker-no-languages
# Keeps services from starting, which is right only for now.
printf '#!/bin/sh\nexit 101\n' > /usr/sbin/policy-rc.d
chmod 755 /usr/sbin/policy-rc.d
echo "hidecore: Asking which programs there are"
apt-get update --quiet
apt-get install --quiet --yes --no-install-recommends --option APT::Status-Fd=1 \
    systemd systemd-sysv dbus dbus-user-session libpam-systemd sudo openssh-server \
    ca-certificates curl iproute2 iputils-ping less nano procps tzdata bash-completion
apt-get clean
rm -f /usr/sbin/policy-rc.d
