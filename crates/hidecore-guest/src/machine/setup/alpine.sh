set -e
export HOME=/root
apk add --no-cache alpine-base openrc busybox-openrc bash bash-completion sudo openssh \
    ca-certificates curl iproute2 iputils less nano procps-ng tzdata util-linux-misc
# No terminals to log in at. At the end of the start a word to hideCore, since
# nothing else says that it is over.
sed -i '/^tty/d; /^#/d' /etc/inittab
echo '::once:/bin/sh -c "echo > /run/hidecore/agent/ready"' >> /etc/inittab
# Leaves out the services that a container has no use for.
sed -i 's/^#*rc_sys=.*/rc_sys="lxc"/' /etc/rc.conf
for service in hostname bootmisc syslog; do
    rc-update add $service boot
done
rc-update add crond default
