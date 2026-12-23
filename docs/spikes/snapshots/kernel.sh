#!/bin/bash
# The guest's kernel as it is, and with what each candidate needs: how much larger.
# WORK is where it is built (ten minutes); the last one, WORK/out/kernel-all, is what
# guest.sh takes. Needs the packages of guest/Dockerfile. x86_64 only.
set -eu
R=$(cd "$(dirname "$0")/../../../guest" && pwd); K=${WORK:?}; cd "$K"; v=$(cat "$R/kernel/version")
[ -f linux-$v.tar.xz ] || curl -sSfLO "https://cdn.kernel.org/pub/linux/kernel/v${v%%.*}.x/linux-$v.tar.xz"
curl -sSfL "https://cdn.kernel.org/pub/linux/kernel/v${v%%.*}.x/sha256sums.asc" | grep " linux-$v.tar.xz$" | sha256sum -c -
[ -d linux-$v ] || { tar -xf linux-$v.tar.xz; for p in $R/kernel/patches/*.patch; do patch -s -d linux-$v -p1 --fuzz=0 < $p; done; }
one() { # NAME OPTIONS…
  n=$1; shift; mkdir -p out obj
  { cat $R/kernel/hidecore.config $R/kernel/hidecore-x86_64.config; for o in "$@"; do echo "$o=y"; done; } > frag-$n
  make -s -C linux-$v O=$K/obj KCONFIG_ALLCONFIG=$K/frag-$n allnoconfig
  for o in "$@"; do grep -qx "$o=y" obj/.config || echo "LOST $o"; done
  make -s -C linux-$v O=$K/obj -j4 bzImage
  cp obj/arch/x86/boot/bzImage out/kernel-$n; cp obj/.config out/config-$n
  echo "$n $(stat -c %s out/kernel-$n) $(size obj/vmlinux | tail -1 | awk '{print $1,$2,$3}')"
}
one base
one xfs CONFIG_XFS_FS CONFIG_XFS_POSIX_ACL
one btrfs CONFIG_BTRFS_FS CONFIG_BTRFS_FS_POSIX_ACL
one thin CONFIG_MD CONFIG_BLK_DEV_DM CONFIG_DM_THIN_PROVISIONING
one all CONFIG_XFS_FS CONFIG_XFS_POSIX_ACL CONFIG_BTRFS_FS CONFIG_BTRFS_FS_POSIX_ACL CONFIG_MD CONFIG_BLK_DEV_DM CONFIG_DM_THIN_PROVISIONING CONFIG_BLK_DEV_LOOP
