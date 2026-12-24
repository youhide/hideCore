#!/bin/bash
# What ssh asks without a terminal, and how. As the user `near`, after `lab.sh up`.
cd ~ || exit
cat >askpass <<'END'
#!/bin/sh
{ printf '%s\n' "$1"; echo ---; } >>"$HOME/asked"
[ -f "$HOME/answer" ] || exit 1
cat "$HOME/answer"
END
chmod 755 askpass
export SSH_ASKPASS=$HOME/askpass SSH_ASKPASS_REQUIRE=force
try() { rm -f ~/asked; echo "== $1"; shift; timeout 20 setsid ssh "$@" fast echo in </dev/null 2>&1 | tail -4; echo "asked:"; cat ~/asked 2>/dev/null; }
cp ~/.ssh/config ~/cfg-locked; sed -i 's/plain/locked/' ~/cfg-locked
rm -f ~/answer
try "unknown host, asked, no answer" -o UserKnownHostsFile=/dev/null -o StrictHostKeyChecking=ask
echo yes > ~/answer
try "unknown host, answered yes" -o UserKnownHostsFile=$HOME/kh1 -o StrictHostKeyChecking=ask
echo "known now:"; cat ~/kh1; rm -f ~/kh1
try "unknown host, BatchMode" -o BatchMode=yes -o UserKnownHostsFile=/dev/null
echo "open sesame" > ~/answer
try "passphrase, right" -F ~/cfg-locked
echo "wrong" > ~/answer
try "passphrase, wrong" -F ~/cfg-locked
rm -f ~/answer
try "passphrase, cancelled" -F ~/cfg-locked
ssh-keygen -q -t ed25519 -N '' -f ~/otherhost <<< y >/dev/null; echo "[127.0.0.1]:2222 $(cut -d' ' -f1,2 ~/otherhost.pub)" > ~/kh2; echo yes > ~/answer
try "changed host key, would say yes" -o UserKnownHostsFile=$HOME/kh2
grep -q "Host inner" ~/.ssh/config || cat >>~/.ssh/config <<'END'
Host outer inner
    HostName 127.0.0.1
    Port 2222
    User far
    IdentityFile ~/.ssh/locked
    IdentitiesOnly yes
Host inner
    ProxyJump outer
END
echo "== through a jump host, a passphrase at both"
rm -f asked; echo "open sesame" >answer
setsid ssh inner "echo in" </dev/null; cat asked
echo "== the same with an agent that has the key"
eval "$(ssh-agent)" >/dev/null; ssh-add ~/.ssh/locked </dev/null 2>/dev/null
rm -f asked answer; setsid ssh inner "echo in" </dev/null; cat asked 2>/dev/null
echo "== an unknown jump host that the user's file accepts, though we ask for the last one"
sed "1i Host outer\n    StrictHostKeyChecking accept-new\n    UserKnownHostsFile ~/khj" ~/.ssh/config >cfg-j
rm -f khj; setsid ssh -F cfg-j -o StrictHostKeyChecking=ask inner "echo in" </dev/null; cat asked 2>/dev/null
kill "$SSH_AGENT_PID"; rm -f khj cfg-j cfg-locked kh2 otherhost* answer asked
