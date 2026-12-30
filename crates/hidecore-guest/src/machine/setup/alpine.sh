set -e
export HOME=/root
echo "hidecore: Asking which programs there are"
# libstdc++: what editors and other tools bring along for musl is linked to it.
apk add --no-cache alpine-base openrc busybox-openrc bash bash-completion sudo openssh \
    ca-certificates curl iproute2 iputils less nano procps-ng tzdata util-linux-misc \
    libstdc++
# No terminals to log in at. A word to hideCore at the end of the start and once
# the services are down, since nothing else says so.
sed -i '/^tty/d; /^#/d' /etc/inittab
echo '::once:/bin/sh -c "echo > /run/hidecore/agent/ready"' >> /etc/inittab
echo '::shutdown:/bin/sh -c "echo > /run/hidecore/agent/down"' >> /etc/inittab
# Leaves out the services that a container has no use for.
sed -i 's/^#*rc_sys=.*/rc_sys="lxc"/' /etc/rc.conf
# The network is there from the start: what needs it need not wait for a service
# that sets it up.
echo 'rc_provide="loopback net"' >> /etc/rc.conf
for service in hostname bootmisc syslog; do
    rc-update add $service boot
done
rc-update add crond default
