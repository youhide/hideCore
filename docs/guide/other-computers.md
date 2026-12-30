# Docker on another computer

The app can show the Docker of a server beside your own: its containers, images, volumes and logs. The way
there is your own `ssh`. Whoever may use a computer's Docker can do everything on that computer, so add only
those that are yours to run.

## Add a server

In **Settings**, **Other computers**, press **Add…** and say where it is: `ana@server`, or a host of your SSH
configuration. **Connect and Add** tries it first.

If `ssh` does not know the server yet, the app shows the fingerprint of its key. Compare it with one that you
have from the server itself, and press **Trust This Server** only if they are the same.

If a server's key has changed, hideCore does not connect.

The server is then in the sidebar, under **Docker on**. While you look at it, `on server` stands beside every
title. **Remove**, in Settings, takes away what you added here, and changes nothing on the server.

## What you can do there

Its projects, containers, images, volumes, networks and logs are there as your own are, and **Activity** shows what its
containers use.

- You can start, stop and delete there, run and pull images, make volumes and networks, and open a shell in a container.
  Every question names the server. What you began goes on when you turn to another computer, and the foot of the
  window tells how it goes.
- What needs files of your computer is not there: folders in a container, builds, compose files, and saving or
  loading images and volumes. For those use `docker --context NAME` in a terminal.
- A port that you publish there is open to whoever reaches the server, unless you put an address before it, as in
  `127.0.0.1:8080`.
- Pulling and pushing give the server the login that Docker has on your computer for that registry.
- If the connection is lost, you see what was there last, and nothing can be changed until it is back.

## Build on it

A server that you added is also a Docker context of the same name. So a heavy build can run there, from any terminal,
while your computer stays free:

```bash
docker --context server build -t shop .
```

The files of the folder go there over `ssh`, and the image stays there. To have it here too:

```bash
docker --context server save shop | docker load
```

It is an image for the server's processor, unless you say another one with `--platform`.

## How it logs in

hideCore uses your own `ssh`, with its settings and keys, and keeps none of them. On a Mac and on Linux you answer in the
app what SSH asks, such as a passphrase or a password. It goes to SSH, and hideCore does not keep it. **Connect in a
Terminal** has SSH ask there. Without OpenSSH 8.4 or later that is the only way.

## On Windows

hideCore logs in to the server several times, because Windows' `ssh` cannot share one login. So there are three
things to have:

- **A login that asks nothing.** A password, or a key with a passphrase that has to be typed, does not do. Below is
  what to do about it.
- **The `docker` command on the server.** The user that you log in as has to find it, and may use Docker.
- **An `ssh` here.** It is part of Windows. If yours lacks it, add **OpenSSH Client** in Windows' settings, under
  the optional features.

### A key that asks nothing

If your key has a passphrase, keep it, and give the key to Windows' SSH agent. It asks for the passphrase
once, and remembers the key after a restart too. The agent is off at first. Turn it on in a PowerShell that
you opened as administrator:

```powershell
Set-Service ssh-agent -StartupType Automatic
Start-Service ssh-agent
```

Then add the key, in a terminal of your own:

```powershell
ssh-add $HOME\.ssh\id_ed25519
```

This has to work without a question before you add the server in hideCore, or press **Try Now** there:

```powershell
ssh ana@server docker version
```

A key without a passphrase works as well. Whoever gets its file can log in, so make one for this server alone.

### Which ssh it uses

The first one on your `PATH`, as when you type `ssh` in a terminal. This shows them in their order:

```powershell
where.exe ssh
```

Windows' own is `C:\Windows\System32\OpenSSH\ssh.exe`. Another one before it works too, with a key that asks
nothing by itself: it may not know Windows' agent, nor the settings for the whole computer in
`C:\ProgramData\ssh\ssh_config`. If the app says that SSH asks for something, though you gave the key to
the agent, look here first. After a change of the `PATH`, quit hideCore's app and open it again.
