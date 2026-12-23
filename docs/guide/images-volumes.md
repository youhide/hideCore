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

## Make a volume, or a copy of one

The **+** of **Volumes** makes an empty one. Containers mount it by its name.

**Duplicate…**, in the menu under the right button, makes a new volume with all that is in this one. The copy
belongs to no project, so taking the project down leaves it alone.

### While containers write to it

A copy of files that change may be of no single moment, and a database may not open it. If containers that
have the volume are running, hideCore says which ones and asks what they do meanwhile:

- **Pause:** they stand still until it is copied. The copy is as a power cut would leave it, which databases
  can start from.
- **Stop and Start Again:** the safest copy. A container that Docker deletes when it stops (`--rm`) can only
  be paused.
- **Leave Running:** nothing stands still.

Keep hideCore open until the copy is done: it has them go on.

## Take a volume to another computer

**Export to a File…**, in the same menu, writes all that is in a volume to one `.tar` file, with its owners
and rights. **Compress it** makes a smaller `.tar.gz`, which takes longer. If you stop it, or it fails, no half
file stays under the name you chose. Only you can read the file: what is in a volume may be secret.

There, press **+** in **Volumes** and **Choose File…**. It takes any `.tar` or `.tar.gz`, not only those of
hideCore, and always makes a new volume: one that is there is never written over.

The first copy downloads a small image that does the copying. It is deleted again afterward.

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
