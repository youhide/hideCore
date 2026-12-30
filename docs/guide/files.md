# Your files in containers

## Mount a folder

Your folders are in containers at the same paths, so this works from any project:

```bash
docker run --rm -v "$PWD":/app -w /app node:24 npm test
```

What a container writes there is yours, not `root`'s.

On Windows your folders are on drives, so a container sees them where you say. In PowerShell:

```powershell
docker run --rm -v "${PWD}:/app" -w /app node:24 npm test
```

`C:\src`, `C:/src` and `/c/src` all name the same folder. A folder of another computer, such as
`\\server\share`, cannot be mounted.

## Which folders can be mounted

| | |
| --- | --- |
| On a Mac | `/Users`, other disks in `/Volumes`, and the temporary folders |
| On Windows | your user folder, `C:\Users\you` |
| On Linux | your home, `/tmp`, `/mnt`, `/media` and `/run/media` |

To add one, or to share less, open Settings, **Shared folders**. It applies when hideCore starts again.

A container that is to have a folder that is not shared does not start, and `docker` says which folder it
is. Folders of the system, such as `/etc` or `/lib/modules`, are the engine's own.

On a Mac the first mount from another disk, or from Documents, Desktop or Downloads, waits for macOS's
question. See [folders macOS asks about](install.md#folders-macos-asks-about).

## Reload on save

Watchers in containers see what you save on your computer, so Vite, nodemon and others reload without
polling. If you turned polling on for another engine, such as with `CHOKIDAR_USEPOLLING`, you can take it
out.

On a Mac, a tool that waits only for a file to be *deleted* may not notice. Those that read the folder
again do.

On Windows, watchers hear what you save at any depth of the folder that a container mounts, with these limits:

- **A folder that a container makes itself** is not heard until the watcher starts again. One that you make on
  Windows is.
- Changes in `node_modules` and `.git` are not heard.
- Of a project with more than 10,000 other folders, some are not heard. `hidecore logs --vm` says so.

What a program reads is right in all of these: it is only not told that something changed.

## Projects on Windows

A container reads a file on your Windows drive through a bridge between Windows and Linux. For a file or two you
do not notice. A program that looks at thousands, such as `npm install`, `git status` or a linter, takes several
times as long as in Linux.

Two things help:

- **Make a [fast folder](#fast-folders)** of `node_modules` and what is like it. The code stays on Windows, and most
  of the files are on Linux' side. An editor on Windows does not find the packages then.
- **Keep in a volume what only containers use,** such as a database's files.

**The first time is the slowest.** Windows Defender looks at each new file once, when anybody first opens it, and a
container waits for that as a program on Windows does. After a `git clone` or an install, the next command that
reads everything takes long, and the one after it does not. Nothing is wrong, and nothing needs to be turned off.

### What is different there

A folder on a Windows drive keeps Windows' rules, also in a container. In a volume, and in a fast folder, all of
this is as on Linux.

- **Rights and owners do not hold.** Each file belongs to `root` and may be read, written and run by all, whatever
  `chmod` and `chown` say. PostgreSQL refuses to start on such a folder: `could not change permissions of
  directory`. Give it a volume. MariaDB and Redis start, but are better off in one too.
- **Names that differ only in case are one file.** `import "./Button"` finds `button.tsx` here, and fails on a
  Linux server. A program that writes `Readme` and then `README` has written one file twice.
- **A link that a container makes** works in containers. Windows' programs follow it only if it leads to
  something that is there, in the same folder or below. At one with `..` in it, Git for Windows stops with
  `Function not implemented`: add it with Git in a container.
- **A file that a Windows program holds open** may be `Permission denied` for a container that replaces or deletes
  it. Close the program, or its preview of the file.
- **There are no sockets and no named pipes** in it. Let a program put its socket in `/tmp` or `/run`.

`node_modules` and `.venv` belong to the system that filled them. What a container installed does not run on
Windows, nor the other way round: install again when you change sides, or keep one of them in a volume.

## Fast folders

Generated folders such as `node_modules`, `target` or `.venv` have thousands of small files. hideCore can
keep them in its own storage, while your code stays shared. On a Mac and on Windows they then skip the
file sharing between it and Linux. It is for the projects you choose.

In Settings, **Shared folders**, press **Add Project…** and choose the project. It begins with
`node_modules`. For others, write them in [config.toml](settings.md#the-configuration-file):

```toml
[hybrid.projects]
"~/Git/shop" = ["node_modules", "packages/web/node_modules"]
"~/Git/api" = ["target"]
```

Start hideCore again, then create the containers again:

```bash
docker compose up -d --force-recreate
```

They find the folder empty at first, so install the dependencies again, in a container.

What to know:

- **On your computer the folder looks empty.** An editor there does not find the packages. What was in the
  folder is hidden from containers, not deleted.
- All containers of the project share the same copy.
- Taking the project out of the list deletes that copy at the next start.

## Give a container less

A container has only the folders you mount. Add `:ro` to let it read and not write:

```bash
docker run --rm -v "$PWD":/src:ro alpine ls /src
```

Mounting `/var/run/docker.sock` or your whole home gives a container all that you can do here. That is so
with every Docker.
