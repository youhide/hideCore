#!/bin/sh
# What the trials need in the distribution hidecore-trial, from Alpine's own repository,
# whose packages apk checks by their signature. Again it does nothing.
#   tools.sh NAME PACKAGE…
set -eu
name=$1
shift
[ -e "/trial/$name.there" ] && exit 0
apk add --quiet --no-progress "$@"
touch "/trial/$name.there"
