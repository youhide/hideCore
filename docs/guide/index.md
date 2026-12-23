# First steps

hideCore runs Docker containers and Linux machines on your computer. It has an app to see and
run them, a command line, and the real Docker Engine: `docker`, Compose and buildx work as you know them.

![The hideCore window, with a Compose project open beside the list](../../site/assets/projects.webp)

## Open it

[Install hideCore](install.md), then open it. The first page says how far the start is, and whether
your Docker commands go to hideCore. The first start takes a little longer: it makes the place that images
and volumes are kept in.

From then on hideCore starts when you log in. You can close the window or quit the app: containers go on.

## Your Docker commands go to hideCore

From the first start on, `docker`, Compose and buildx use hideCore, in every terminal: there is nothing to
set. A terminal that was open before does not know that yet: open a new one. If you had another engine, it stays as it was, and you can
[copy what is in it or switch back](moving.md).

You need not install Docker. Where there is no `docker` command, hideCore brings one, with Compose and
buildx: it is in `~/.hidecore/bin`, and one line at the end of your shell's startup file (`~/.zprofile` on
most Macs) puts that folder on the `PATH`. For a shell other than zsh, bash and fish, add the folder
yourself. On Windows the first start puts hideCore's `docker` on the `PATH`, after any that you have.

## Run a container

```bash
docker run -d --name hello nginx
```

It shows in the app under **Containers**. Its page is at `http://hello.hidecore.localhost`, without
publishing a port. On Linux the address ends in `:7080`. [Ports and names](ports.md) has the rest.

## Run a project

In a folder with a `compose.yaml`:

```bash
docker compose up -d
```

The project is under **Projects**, with its services, their addresses and their output together. See
[Containers and projects](containers.md).

## When nothing runs

After five minutes without use and without a running container, hideCore goes to sleep and gives its
memory back. The next `docker` command wakes it up by itself. You need to do nothing, and can
[change when it sleeps](settings.md#when-nothing-uses-it).

An open window does not keep it awake. While it sleeps, the app shows what it last saw.

## Where to go next

- You have images and volumes in another engine: [bring them over](moving.md).
- Your project is slow to install or build: [fast folders](files.md#fast-folders).
- You need a whole Linux system, and not a container: [Linux machines](machines.md).
- Something does not work: [when something fails](troubleshooting.md).
