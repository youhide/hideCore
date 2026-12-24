# Lists what each compositor gives to any program, and to one behind a security context.
# Runs in the image as the user with ID 1000. /w has `ctx`, which is context.rs, built.
cat > /tmp/in.sh <<'I'
export XDG_RUNTIME_DIR=/run/user/1000 LIBGL_ALWAYS_SOFTWARE=1
c=$1; case $c in
mutter) mutter --headless --wayland --no-x11 --virtual-monitor 1280x800 --wayland-display w0 >/tmp/$c.log 2>&1 & ;;
kwin) kwin_wayland --virtual --socket w0 >/tmp/$c.log 2>&1 & ;;
sway) WLR_BACKENDS=headless WLR_RENDERER=pixman WAYLAND_DISPLAY= sway -c /dev/null >/tmp/$c.log 2>&1 & ;;
weston) weston --backend=headless --socket=w0 >/tmp/$c.log 2>&1 & ;;
esac
for i in $(seq 60); do s=$(ls $XDG_RUNTIME_DIR | grep -E '^(w0|wayland-[0-9])$' | head -1); [ -n "$s" ] && break; sleep .5; done; sleep 2
export WAYLAND_DISPLAY=$s; echo "=== $c ($s)"; [ -z "$s" ] && tail -5 /tmp/$c.log
wayland-info 2>/dev/null | sed -n "s/^interface: '\([^']*\)'.*/\1/p" | sort -u > /tmp/$c.all; wc -l < /tmp/$c.all
/w/ctx $XDG_RUNTIME_DIR/inner > /tmp/ctx.log 2>&1 & sleep 1; cat /tmp/ctx.log
if grep -q listening /tmp/ctx.log; then WAYLAND_DISPLAY=inner wayland-info 2>/dev/null | sed -n "s/^interface: '\([^']*\)'.*/\1/p" | sort -u > /tmp/$c.in; echo "inside $(wc -l < /tmp/$c.in); withheld: $(comm -23 /tmp/$c.all /tmp/$c.in | tr '\n' ' ')"; else echo "all: $(tr '\n' ' ' < /tmp/$c.all)"; fi
kill %2 %1; wait
rm -rf /run/user/1000/*
I
for c in ${WHICH:-mutter kwin sway weston}; do timeout 90 dbus-run-session -- bash /tmp/in.sh $c 2>&1; done
