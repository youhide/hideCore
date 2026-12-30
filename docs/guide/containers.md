# Containers and projects

Everything you make with `docker` and `docker compose` shows in the app at once, and what you do in the
app is what the commands would do.

## See what runs

**Containers** has all of them, with their state, image and ports. **Projects** has one line for each
Compose project. Press a line to open it beside the list, and a column's title to sort by it. The search
is at the top: ⌘F on a Mac, Ctrl+F on Linux and Windows.

![All containers in a table](../../site/assets/containers.webp)

## Start, stop, restart and delete

The buttons at the end of each line do that, and so do those of an open container. A right click on a line
opens a menu with all of it, and with **Copy Name** and **Copy ID**. What cannot
be done now says why there. Every page of the app has that menu.

By the keyboard: the arrows choose a line, ⇧F10 opens its menu, ⌘C copies its name and ⌫ deletes it, after
asking. On Linux and Windows they are Shift+F10 or the menu key, Ctrl+C and Delete.

For several at once, press more lines with ⌘ on a Mac or Ctrl on Linux and Windows, or press one with Shift
for all up to it. ⌘A or Ctrl+A takes all. What can be done to them is under the list, and in the menu.

Deleting a container loses what it wrote outside its volumes. The volumes and the image stay.

## Run an image

The **+** of **Containers** runs one. Say which image, such as `nginx`; the rest you can leave as it is:

- **Name**: without one, Docker chooses it.
- **Ports**: one of this computer, and the one of the container it leads to, such as `8080` and `80`. With
  `127.0.0.1:8080`, only this computer reaches it.
- **Folders and volumes**: what the container has from outside, and keeps when it goes. A volume that does not
  exist is made.
- **Variables**: besides those of the image.
- **Network**, and whether Docker starts the container again when it ends.

An image that is not here is pulled first, with its progress beside the list. **Stop** gives it up. If
something was wrong, press **+** again: what you had filled in is still there.

## Pause it, rename it, make it again

These are in the menu under the right button, with its pages, its logs, its files, its image and its project.

Docker cannot change the ports, folders or variables of a container that exists. **Make Again…** opens the form
with what it was made with. Change what you want, and another container takes its place and starts:

- What the old one wrote outside its folders and volumes is lost, and so are its logs.
- Its folders and volumes stay, and so does every setting that the form does not show, but for a fixed MAC
  address.
- If the new one cannot be made, or ends with an error at once, the old one comes back as it was.

A container that was run with `--rm` cannot be made again: it is gone as soon as it stops.

## Work with a Compose project

The **+** of **Projects** starts one: choose its Compose file, or the folder with one. What Compose does shows
beside the list. It is the same as this in that folder:

```bash
docker compose up -d
```

Variables that only your terminal has are not in the app: put them in the project's `.env`.

Open it under **Projects**:

- **Services** has each service with its state, its addresses and its own buttons.
- **Logs** has the output of all services together.

Starting a project in the app respects `depends_on`, and waits for a service to be healthy where the
project says so. **Stop** and **Delete** are for the whole project. Deleting is
`docker compose down`: containers and networks go, while volumes, images and your files stay.

The menu under the right button has more:

- **Open in the Browser** has each service with a page.
- **Open Folder** and **Open Compose File** open them on your computer.
- **Pull and Recreate…** pulls the images of the services, and makes again the containers whose image or part
  of the Compose file changed. What those wrote outside their volumes is lost.
- **Delete with Volumes…** also deletes the data. It first lists the volumes, and asks once more.

After a change to `compose.yaml`, start it with **+** again, or use **Pull and Recreate…**.

## Look into a container

![A container open beside the list](../../site/assets/container.webp)

- **Overview**: its addresses, ports, mounts, networks and what it uses now.
- **Logs**: its output as it comes, with a button to copy all of it. Docker keeps the last 300 MB of each
  container, unless it was made with `--log-opt` or `logging:` of its own. A container made before 0.7.0 keeps
  all of it: make it again to change that.
- **Files**: its folders and files, also while it is stopped, and a button to save a copy. The volumes and
  folders mounted in it are not there: look for them under **Volumes**, or on your computer.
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

**On Linux, if a program in the container says that it may not open `/dev/kvm`:** your user may not either, and
`hidecore status` says so. Being in the group `kvm` is not enough: containers do not get your groups. This gives
it to you alone, until the computer restarts, and to the containers that run already:

```bash
sudo setfacl -m u:$USER:rw /dev/kvm
```

**If Docker says that there is no such device:**

- **On Linux** this computer has none, or got it after hideCore started. Then `hidecore restart` helps.
- **On Windows** WSL has no virtualization to pass on. It needs Windows 11, and a processor that allows it.

On a Mac there is no `/dev/kvm` yet.

## Give a container a board or a serial adapter

On a Mac: see [Boards and serial adapters](devices.md#use-it-in-a-container).

## Open a window from a container

On Linux and on a Mac, a program in a container opens windows on your desktop if you give it the way there. On a Mac
turn that on first: in Settings, **Linux programs open windows here**, and then **Apply**.

```bash
docker run -v /run/hidecore/windows:/run/windows -e WAYLAND_DISPLAY=/run/windows/wayland-0 IMAGE
```

What it can do then, and on which desktops, is the same as [for a machine](machines.md#open-a-window-from-it).

Programs that know only X11 have a way of their own, on a Mac:

```bash
docker run -v /run/hidecore/windows/x11:/tmp/.X11-unix -e DISPLAY=:0 IMAGE
```

**All containers that can reach that screen share it.** They can see each other's X11 windows, read what you type in
them, and type there themselves. That is how X11 works. A container that is given all of `/run/hidecore/windows`
can reach it too. Give one that you do not trust the way for Wayland alone, which has none of that:

```bash
docker run -v /run/hidecore/windows/wayland-0:/run/windows/wayland-0 -e WAYLAND_DISPLAY=/run/windows/wayland-0 IMAGE
```

On a Mac, a GTK 4 program that is slow, or whose window stays empty, may want `-e GSK_RENDERER=cairo` as well.

## From the menu bar or the tray

hideCore's icon stays there with the window closed. Its menu opens pages in the browser and shells in
containers, and puts hideCore to sleep. If something runs, it says what will stop.

The icon tells what goes on:

- **Its core runs from cell to cell** while something is built, or while the app does something for you.
- **The cells come one by one** while hideCore starts or wakes up.
- **They hop once** when a container or a machine has come up.
- **The lowest one blinks three times** when a container ended with an error.
- **All of it is faint** while hideCore sleeps.

It moves only then. If your system is set to less motion, it does not move at all.

## Tools that do not know Docker contexts

Some tools want the address of Docker's socket: Docker's library for Node and Testcontainers, for example. On
a Mac and on Linux:

```bash
export DOCKER_HOST=unix://$HOME/.hidecore/run/docker.sock
```

On Windows, in PowerShell:

```powershell
$env:DOCKER_HOST = docker context inspect hidecore --format "{{.Endpoints.docker.Host}}"
```

The app has the address under **Settings**, **Docker**, with a button that copies it.

**Testcontainers for Node on Windows** needs it written in another way, or it says `Could not find a working
container runtime strategy`. After the line above:

```powershell
$env:DOCKER_HOST = $env:DOCKER_HOST.Replace("/./pipe/", "/.\pipe\")
```
