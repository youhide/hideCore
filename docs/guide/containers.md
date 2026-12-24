# Containers and projects

Everything you make with `docker` and `docker compose` shows in the app at once, and what you do in the
app is what the commands would do.

## See what runs

**Containers** has all of them, with their state, image and ports. **Projects** has one line for each
Compose project. Press a line to open it beside the list, and a column's title to sort by it. The search
is at the top: ⌘F on a Mac, Ctrl+F on Linux.

![All containers in a table](../../site/assets/containers.webp)

## Start, stop, restart and delete

The buttons at the end of each line do that, and so do those of an open container.

Deleting a container loses what it wrote outside its volumes. The volumes and the image stay.

## Work with a Compose project

Start a project from its folder:

```bash
docker compose up -d
```

In the app, open it under **Projects**:

- **Services** has each service with its state, its addresses and its own buttons.
- **Logs** has the output of all services together.

Starting a project in the app respects `depends_on`, and waits for a service to be healthy where the
project says so. **Stop** and **Delete** are for the whole project. Deleting is
`docker compose down`: containers and networks go, while volumes, images and your files stay.

The app starts what Compose has made. After a change to `compose.yaml`, run `docker compose up -d` again.

## Look into a container

![A container open beside the list](../../site/assets/container.webp)

- **Overview**: its addresses, ports, mounts, networks and what it uses now.
- **Logs**: its output as it comes, with a button to copy all of it.
- **Environment** and **Labels**.
- **Inspect**: everything Docker says about it.

## Open a shell in it

Press the shell button. It opens in your terminal, with `bash` if the container has it and `sh` if not.
Settings, **Shells**, says which terminal.

From a terminal:

```bash
docker exec -it hello sh
```

## See what they use

**Activity** has the processor, memory, disk and network of each container and machine while it runs, with
curves of the last minutes. **Where the memory goes** also counts what no container holds.

![What each container and machine uses](../../site/assets/activity.webp)

In a terminal:

```bash
hidecore status --memory
```

## Look at a build

**Builds** has what `docker build` and `docker compose build` made and what is being built now, each step
with its time and its output. One that failed says why.

Only builds of Docker's own builder are there, and not those of one you made with
`docker buildx create`.

## Run virtual machines in a container

On Windows and Linux a container can have the processor's own virtualization, which Android's emulator and
QEMU need to be fast. Ask for it by name:

```bash
docker run --rm --device /dev/kvm alpine ls -l /dev/kvm
```

If Docker says that there is no such device:

- **On Linux** your user may not open `/dev/kvm`. Being in the group `kvm` is not enough: containers do not
  get your groups. This gives it to you alone, until the computer restarts:

  ```bash
  sudo setfacl -m u:$USER:rw /dev/kvm
  ```

  Then run `hidecore stop` and `hidecore start`.
- **On Windows** WSL has no virtualization to pass on. It needs Windows 11, and a processor that allows it.

On a Mac there is no `/dev/kvm` yet.

## From the menu bar or the tray

hideCore's icon stays there with the window closed. Its menu opens pages in the browser and shells in
containers, and puts hideCore to sleep. If something runs, it says what will stop.

## Tools that do not know Docker contexts

Some tools want the address of Docker's socket:

```bash
export DOCKER_HOST=unix://$HOME/.hidecore/run/docker.sock
```

The app has this line, and others, under **Commands**.
