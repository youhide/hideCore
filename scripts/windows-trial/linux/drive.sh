#!/bin/sh
# Mounts one Windows folder, as hideCore's launcher would.
#   drive.sh 'C:\FOLDER' TARGET [OPTIONS]
set -eu
mkdir -p "$2"
umount "$2" 2>/dev/null || true
mount -t drvfs ${3:+-o "$3"} "$1" "$2"
grep " $2 " /proc/self/mounts
