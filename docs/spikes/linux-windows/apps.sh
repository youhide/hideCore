# Has programs redraw under a headless sway, and says how much. Runs as globals.sh does.
export XDG_RUNTIME_DIR=/run/user/1000 LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER=cairo HOME=/tmp MOZ_ENABLE_WAYLAND=1
echo 'output HEADLESS-1 mode 1920x1200
default_border none' > /tmp/c; WLR_BACKENDS=headless WLR_RENDERER=pixman sway -c /tmp/c >/tmp/sway.log 2>&1 & sleep 4; export WAYLAND_DISPLAY=wayland-1 SWAYSOCK=$(ls /run/user/1000/sway-ipc* | head -1)
/w/ctx /run/user/1000/inner >/dev/null 2>&1 & sleep 1
seq 1 4000 | sed 's/$/ the quick brown fox jumps over the lazy dog, and some more words of an ordinary text/' > /tmp/t.txt
part() { n=$1; secs=$2; shift 2; a=$(wc -l < /tmp/$app.log); "$@"; sed -n "$a,\$p" /tmp/$app.log > /tmp/part; echo "$app, $n: $( (grep create_buffer /tmp/$app.log; cat /tmp/part) > /tmp/p2; python3 /w/damage.py /tmp/p2 $secs)"; }
typ() { wtype -d 100 "the quick brown fox jumps over the lazy dog, one two three"; sleep .3; }
scr() { for i in $(seq 40); do wtype -k Next; sleep .12; done; }
run() { app=$1; shift; WAYLAND_DISPLAY=inner WAYLAND_DEBUG=client "$@" > /tmp/$app.log 2>&1 & P=$!; sleep ${W:-6}; swaymsg -t get_tree | grep -o '"app_id": "[^"]*"\|"name": "[^"]*t.txt[^"]*"' | grep -v null | head -2 | tr '\n' ' '; }
run foot foot; part "idle" 5 sleep 5; part "typing" 6 typ; part "yes, a flood of lines" 5 sh -c 'wtype "seq 1 9999999"; wtype -k Return; sleep 5'; grim -t ppm /w/foot.ppm; kill $P; sleep 1
run editor gnome-text-editor -s /tmp/t.txt; grim -t ppm /w/editor.ppm; part "idle" 5 sleep 5; part "typing" 6 typ; part "a page at a time" 6 scr; grim -t ppm /w/editor2.ppm; kill $P; sleep 1
W=25; run firefox firefox --no-remote --profile $(mktemp -d) file:///tmp/t.txt; grim -t ppm /w/firefox.ppm; part "idle" 5 sleep 5; part "a page at a time" 6 scr; tail -3 /tmp/firefox.log | cut -c1-200; kill $P
