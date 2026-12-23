#!/bin/sh
exec dockerd --data-root $S/docker --exec-root /run/hc-docker --pidfile /run/hc-docker.pid --host unix:///run/hc-docker.sock --add-runtime here=$S/runc-here --default-runtime here "$@"
