#!/bin/bash
# A connection of our own beside the settings that the user has for the host. As `near`.
cd ~; cp ~/.ssh/config ~/cfg-mux; cat >> ~/cfg-mux <<'E'
Host full
    HostName 127.0.0.1
    Port 2222
    User far
    IdentityFile ~/.ssh/plain
    LocalForward 9 127.0.0.1:1
    RemoteCommand tmux attach
    RequestTTY yes
    ControlMaster auto
    ControlPath ~/users-own
    ControlPersist 10m
    LogLevel DEBUG
E
echo "== the user's settings alone"; timeout 5 ssh -F cfg-mux -o ExitOnForwardFailure=yes -o ControlPersist=no -NT full 2>&1 | grep -v debug | cat -v | head -3
O="-F $HOME/cfg-mux -o ControlMaster=yes -o ControlPath=$HOME/ours -o ControlPersist=no -o ClearAllForwardings=yes -o RemoteCommand=none -o RequestTTY=no -o PermitLocalCommand=no -o ForwardAgent=no -o ForwardX11=no -o LogLevel=ERROR -o StrictHostKeyChecking=ask -o UserKnownHostsFile=$HOME/.ssh/known_hosts"
ssh $O -N -T -- full & p=$!; while [ ! -S ours ]; do sleep .05; done
echo "== asked through ours"; time ssh -F none -S ours x 'echo "$HOME"; command -v docker; id -Gn'
ssh -F none -S ours -O forward -L $HOME/fw.sock:/var/run/docker.sock x; echo "forward $?"; ls -l fw.sock ours; curl -s --unix-socket fw.sock http://d/_ping; echo; ls users-own 2>&1
ssh -F none -S ours -O cancel -L $HOME/fw.sock:/var/run/docker.sock x; echo "cancel $?"; ls fw.sock 2>&1
kill $p; wait $p; echo "gone: $?"; ls ours 2>&1
echo "== after kill -9 of the ssh"; ssh $O -N -T -- full & p=$!; while [ ! -S ours ]; do sleep .05; done; kill -9 $p; ls ours; ssh $O -N -T -- full & p=$!; sleep 1; ssh -F none -S ours -O check x; kill $p
