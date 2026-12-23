# Images, volumes and networks

## See what there is, and who uses it

**Images** and **Volumes** have the size of each and the containers that use it. **Networks** has the same
for networks. Its **+** makes one, and the menu under the right button connects containers to it.

![The images, with their sizes and who uses them](../../site/assets/images.webp)

## Look at the files

Open an image or a volume and press **Files**. You go through its folders and read text files without
starting a container. It is only to look: nothing changes.

![The volumes, with their sizes and who uses them](../../site/assets/volumes.webp)

hideCore has to be awake for this. If it sleeps, press **Wake It Now**.

## Save a copy on your computer

In **Files**, go to the file or folder and press **Save a Copy…**. It asks where. Links are copied as
links, while sockets and devices are left out.

What comes from an image you do not trust is as good as that image: look before you open it.

## Delete them

The bin at the end of a line deletes, after asking. Docker keeps an image or a volume while a container
uses it, and the question says which one does.

**Delete Unused…**, under the list of images, volumes, networks or containers, first shows what no container
uses and how much space comes back. Only what is marked there goes. Volumes with a name are not, until you
mark them: they may be the data of a project that was taken down.

Work that takes time, such as deleting many, goes on while you do something else. A line at the foot of the
window says how far it is; press it for all that it wrote, and to stop it. If it fails, the line stays until you
have read why. Quitting asks first while something goes on.

In a terminal, to delete all images that no container uses:

```bash
docker image prune --all
```

And volumes without a name of their own that no container uses:

```bash
docker volume prune
```

## Make a network

Containers in a network of their own find each other by name. Under **Networks**, press **+**, or in a
terminal:

```bash
docker network create shared
```

The form also has the addresses its containers get, if you need certain ones, and **Reaches outside**: off,
its containers reach only each other.

A right click on a network connects a container to it or disconnects one, while the container runs.

## Get the space back

You do not need to do anything. On a Mac, what you delete in Docker also leaves the disk of the Mac. On
Linux they are plain files.

Everything is in `~/.hidecore`. On a Mac its disk takes only what it uses, and may grow to 64 GiB:
[raise that](settings.md#processors-memory-and-disk) if you need more.
[Settings](settings.md#processors-memory-and-disk) changes that.
