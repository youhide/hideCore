#!/bin/sh
# Checks a kernel configuration against Docker's own list: Moby's
# contrib/check-config.sh, pinned to a release and its checksum. Every option
# it calls generally necessary must be on; the optional ones it misses are
# listed, and hidecore.config decides which of those the guest has.
# Usage: check-docker.sh KERNEL_CONFIG
set -eu
config=$1
tag=docker-v29.10.2
sum=07dd6666c6f1edb3c8f6e534aeb0926683967e4dca358c4e7df53582713f7f4d

script=$(mktemp)
trap 'rm -f "$script"' EXIT
curl -sSfL "https://raw.githubusercontent.com/moby/moby/$tag/contrib/check-config.sh" -o "$script"
echo "$sum  $script" | sha256sum -c - >/dev/null

# It also looks at the machine it runs on (cgroups, AppArmor): only the
# kernel options matter here, so its exit code does not.
report=$(NO_COLOR=1 sh "$script" "$config" 2>&1 || true)
required=$(echo "$report" | sed -n '/^Generally Necessary:/,/^Optional Features:/p' \
  | grep -oE 'CONFIG_[A-Z0-9_]+: missing' || true)
optional=$(echo "$report" | sed -n '/^Optional Features:/,$p' \
  | grep -oE 'CONFIG_[A-Z0-9_]+: missing' | sed 's/: missing//' | tr '\n' ' ' || true)

[ -n "$optional" ] && echo "Docker options left out: $optional"
if [ -n "$required" ]; then
  echo "Docker needs options the kernel lacks:" >&2
  echo "$required" >&2
  exit 1
fi
echo "Docker finds every option it needs ($tag)"
