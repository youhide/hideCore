# Your files in containers

## Mount a folder

Your folders are in containers at the same paths, so this works from any project:

```bash
docker run --rm -v "$PWD":/app -w /app node:24 npm test
```

What a container writes there is yours, not `root`'s.

## Which folders can be mounted

| | |
| --- | --- |
| On a Mac | `/Users`, other disks in `/Volumes`, and the temporary folders |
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

## Fast folders

Generated folders such as `node_modules`, `target` or `.venv` have thousands of small files. hideCore can
keep them in its own storage, while your code stays shared. On a Mac they then skip the file sharing
between it and Linux. It is for the projects you choose.

In Settings, **Fast folders**, press **Add Project…** and choose the project. It begins with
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
