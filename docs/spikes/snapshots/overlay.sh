#!/bin/bash
# What a machine would meet if its files were overlayfs layers on ext4: yes or no,
# and what the first write to a large file costs.
. "$(dirname "$0")/common.sh"
disk ext4 12G
cd "$mnt"
yes_no() { if "${@:2}" >/dev/null 2>"$WORK/said"; then echo "$1: yes"; else echo "$1: no ($(tail -1 "$WORK/said"))"; fi; }

for options in "" ",redirect_dir=on,index=on" ; do
  rm -rf low up work all; mkdir -p low/dir up work all
  echo one > low/dir/file; echo old > low/a; ln low/a low/b; echo old > low/seen; echo old > low/watched
  mount -t overlay overlay -o "lowerdir=low,upperdir=up,workdir=work$options" all
  echo "== options: ${options:-none}"
  yes_no "rename(2) of a folder from below" python3 -c 'import os; os.rename("all/dir", "all/moved")'
  echo new > all/a
  echo "a file with two names, one written: the other has $(cat all/b), $(stat -c %h all/b) links"
  exec 7< all/seen; echo new > all/seen
  echo "a file that was open while another program wrote to it: $(cat <&7)"; exec 7<&-
  timeout 2 inotifywait -q -e modify,close_write all/watched > events 2>/dev/null & sleep 0.5
  python3 -c 'f=open("all/watched","r+"); f.write("new"); f.close()'; wait || true
  echo "a watch set before the first write hears: $(wc -l < events) events"
  yes_no "name_to_handle_at" python3 -c '
import ctypes,sys
libc=ctypes.CDLL(None,use_errno=True)
class H(ctypes.Structure): _fields_=[("n",ctypes.c_uint),("t",ctypes.c_int),("b",ctypes.c_char*128)]
h=H(128,0,b""); m=ctypes.c_int()
if libc.name_to_handle_at(-100,b"all/a",ctypes.byref(h),ctypes.byref(m),0): sys.exit(ctypes.get_errno() and __import__("os").strerror(ctypes.get_errno()))'
  mkdir -p all/d/{low,up,work,all}
  yes_no "overlayfs in it, for Docker in the machine" mount -t overlay o -o lowerdir=all/d/low,upperdir=all/d/up,workdir=all/d/work all/d/all
  umount all/d/all 2>/dev/null || true
  mkdir -p mapped
  # The same command on plain ext4 is in trees.sh, and works.
  yes_no "the mount with other owners that a machine has" mount --bind -o X-mount.idmap=b:0:1048576:65536 all mapped
  umount mapped 2>/dev/null || true
  umount all
done

rm -rf low up work all; mkdir -p low up work all
head -c 2G /dev/urandom > low/database
mount -t overlay overlay -o lowerdir=low,upperdir=up,workdir=work all
for n in 1 2 3; do
  cold; umount all; rm -rf up work; mkdir up work
  mount -t overlay overlay -o lowerdir=low,upperdir=up,workdir=work all
  s=$(timed python3 -c 'f=open("all/database","r+b"); f.seek(4096); f.write(b"x"*8192); f.close()')
  echo "the first 8 KiB written into a file of 2 GiB: $s s, and $(du -sm up | cut -f1) MiB more"
done
umount all; rm -rf low up work

# Layers that pile up: a tree of folders, looked through with N layers.
mkdir -p l0; for i in $(seq 200); do mkdir l0/$i; for j in $(seq 50); do : > l0/$i/$j; done; done
for n in 1 10 50 100; do
  lower=; for i in $(seq "$n"); do mkdir -p "l$i/1"; : > "l$i/1/x$i"; lower=l$i:$lower; done
  mkdir -p up work all; mount -t overlay overlay -o "lowerdir=${lower}l0,upperdir=up,workdir=work" all
  echo "$n layers above: find $(for t in 1 2 3; do cold; timed find all -size +1; done | paste -sd' ') s; 10,000 names that are not there $(python3 - <<'P'
import os,time
b=time.time()
for i in range(10000): os.path.exists("all/none%d"%i)
print("%.2f s"%(time.time()-b))
P
)"
  umount all; rm -rf up work
done
cd /; undisk
