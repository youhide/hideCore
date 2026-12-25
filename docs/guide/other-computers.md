# Docker on another computer

The app can show the Docker of a server beside your own: its containers, images, volumes and logs. The way
there is your own `ssh`. Whoever may use a computer's Docker can do everything on that computer, so add only
those that are yours to run.

## Add a server

In **Settings**, **Other computers**, press **Add…** and say where it is: `ana@server`, or a host of your SSH
configuration. **Connect and Add** tries it first.

If `ssh` does not know the server yet, the app shows the fingerprint of its key. Compare it with one that you
have from the server itself, and press **Trust This Server** only if they are the same.

The server is then in the sidebar, under **Docker on**. While you look at it, `on server` stands beside every
title.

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
