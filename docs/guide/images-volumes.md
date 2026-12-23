# Images and volumes

## See what there is, and who uses it

**Images** and **Volumes** have the size of each and the containers that use it. **Networks** has the same
for networks.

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

On Windows, a volume that you export straight to an external disk opens only for you, on this computer: to take
it to another, export it to your own folder and copy the file to the disk.

## Delete them

The bin at the end of a line deletes, after asking. Docker keeps an image or a volume while a container
uses it, and the question says which one does.

To delete all images that no container uses:

```bash
docker image prune --all
```

And volumes without a name of their own that no container uses:

```bash
docker volume prune
```

## Get the space back

You do not need to do anything. On a Mac, what you delete in Docker also leaves the disk of the Mac. On
Linux they are plain files.

Everything is in `~/.hidecore`. On a Mac its disk takes only what it uses, and may grow to 64 GiB:
[raise that](settings.md#processors-memory-and-disk) if you need more.
[Settings](settings.md#processors-memory-and-disk) changes that.
