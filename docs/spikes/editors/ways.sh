#!/bin/bash
# What an editor needs of `ssh` to a machine, one by one: ways.sh NAME... on the computer that hideCore runs on.
# Leaves nothing in the machine. Each line: ok or FAILED, and what it was.
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
say() { if [ "$1" = 0 ]; then echo "ok      $host: $2"; else echo "FAILED  $host: $2"; fi; }
tenths() { echo "$(($1 / 10)).$(($1 % 10))"; }
head -c 200M /dev/urandom > "$work/big"; sum=$(sha256sum < "$work/big")
for name; do
  host=$name.hidecore; ssh() { command ssh -o BatchMode=yes "$@"; }
  ssh "$host" 'exit 7'; [ $? = 7 ]; say $? "a command's exit status"
  [ "$(ssh "$host" 'cat; echo err >&2' <<< in 2> "$work/err")" = in ] && [ "$(cat "$work/err")" = err ]; say $? "input, output and errors, apart"
  [ "$(ssh -tt "$host" 'tty; stty size' < /dev/null | tr -d '\r' | head -1 | cut -c1-9)" = /dev/pts/ ]; say $? "a terminal"
  for how in "" -O; do
    a=$(date +%s%1N); scp -q -B $how "$work/big" "$host:ways.big"; b=$(date +%s%1N)
    scp -q -B $how "$host:ways.big" "$work/back"; c=$(date +%s%1N)
    [ "$sum" = "$(sha256sum < "$work/back")" ]; say $? "scp $how there and back, 200 MB in $(tenths $((b - a))) and $(tenths $((c - b))) s"; rm -f "$work/back"
  done
  echo -e "put $work/err ways.a\nrename ways.a ways.b\nls -l ways.b\nrm ways.b\nrm ways.big" | sftp -q -b - "$host" > /dev/null; say $? "sftp: put, rename, list, remove"
  # One connection, as editors have it, and all that goes over it.
  ssh -fN -o ControlMaster=yes -o ControlPath="$work/$name" -L 7101:127.0.0.1:7102 -L "$work/$name.sock:/tmp/ways.sock" -D 7103 -R 7104:127.0.0.1:7105 "$host"; say $? "a connection with forwarding, and nothing run"
  over() { ssh -o ControlMaster=no -o ControlPath="$work/$name" "$host" "$@"; }
  over 'python3 --version' > /dev/null 2>&1 || python=no
  over 'cat > /tmp/ways.sh; chmod +x /tmp/ways.sh' <<< $'#!/bin/bash\ncat /dev/urandom | head -c 3000000 | tee >(sha256sum >&2)'
  many=0; for n in $(seq 24); do over 'sleep 6; echo here' > "$work/many.$n" 2>>"$work/refused" & done; wait $(jobs -p) 2>/dev/null; many=$(cat "$work"/many.* | grep -c here); rm "$work"/many.*
  [ "$many" = 24 ]; say $? "24 sessions at once on it: $many, of which $(grep -c -i refused "$work/refused") were refused and got a connection of their own"
  ssh -o ControlPath="$work/$name" -O exit "$host" 2> /dev/null; say $? "it ends"
  ssh "$host" 'rm -f /tmp/ways.sh; (setsid sleep 20 > /dev/null 2>&1 < /dev/null &)'; ssh "$host" 'pgrep -f "^sleep 20" > /dev/null'; say $? "what is left in the background stays"
  ssh "$host" 'printf "watches %s, instances %s, open files %s, sessions %s, umask %s\n" $(cat /proc/sys/fs/inotify/max_user_watches /proc/sys/fs/inotify/max_user_instances) $(ulimit -n) "$(sudo sshd -T 2>/dev/null | grep -i maxsessions)" $(umask)'
  ssh "$host" 'for p in bash tar gzip gunzip curl wget flock ps base64 git unzip python3 rsync scp; do command -v $p > /dev/null || printf "%s " $p; done; echo "are not there"; echo "runtime dir ${XDG_RUNTIME_DIR-none}, $(ldd --version 2>&1 | head -1)"; ls /usr/lib/libstdc++.so.6 /usr/lib64/libstdc++.so.6 /usr/lib/*/libstdc++.so.6 2>/dev/null | head -1'
done
