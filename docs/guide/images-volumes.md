# Images, volumes and networks

## See what there is, and who uses it

**Images** and **Volumes** have the size of each and the containers that use it. **Networks** has the same
for networks. Its **+** makes one, and its line's menu connects containers to it.

![The images, with their sizes and who uses them](../../site/assets/images.webp)

## Pull an image

The **+** of **Images** pulls one by its name, such as `nginx` or `ghcr.io/ana/shop:1`. Choose another
processor if you need the image for [another computer](processors.md). How far it is shows beside the list, and
**Stop** gives it up.

**Pull Again…**, in the menu under the right button, asks the registry whether it has a newer one. If it has, the
name goes to that, and the one you had stays without a name until you delete it.

The same menu has **Run…**, which opens the [form of the containers](containers.md) with the image in it, and
**Show Container**, with those that were made of it.

## Give it a name, and push it

**Tag…** gives an image one more name. A name belongs to one image: if another has it, hideCore asks before it
takes it.

**Push…** sends an image to a registry. The name says which: `ana/shop:1` goes to Docker Hub, and
`ghcr.io/ana/shop:1` to `ghcr.io`. Before you press **Push**, the form says where it goes. Whoever may read it there
can get it, and that is everybody if it is public.

hideCore uses the logins that `docker` has, and never reads them itself. Without one, log in once in a terminal:

```bash
docker login ghcr.io
```

Docker keeps the password in the keychain on a Mac, and in the desktop's keyring on Linux, if there is one and
it is unlocked when hideCore starts. Without a keyring, as on a server, Docker keeps it in its own file,
`~/.docker/config.json`, where whoever reads the file reads the password.

## Save an image to a file

**Save to File…**, in the menu of an image, writes it with all its names to one `.tar` file. If you stop it, or it
fails, no half file stays under the name you chose.

**Load File…**, under the list of images, takes such a file, also one of `docker save` on another computer. If a name in
it belongs to another image here, hideCore says so and asks first.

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

## Keep a volume as it is now, and go back

Before a migration of a database, or anything else you may regret, choose **Take a Snapshot…** in the volume's
menu. If it goes wrong, open the volume and press **Go Back…** beside the snapshot. In a terminal:

```bash
hidecore volume snapshot shop_db before-migration
```

```bash
hidecore volume back shop_db before-migration
```

- **Going back stops the containers that have the volume,** and starts them again after. hideCore names them first.
  What changed since the snapshot is lost, unless you leave **Keep it as it is now, too** on, or say `--keep`.
- **A snapshot stays when its volume is deleted,** also by `docker compose down -v`. The volume then shows as
  "Deleted, 2 snapshots" in **Volumes**, and going back makes it again, for the same project.
- **New Volume…**, beside a snapshot, makes a second volume of it and leaves this one alone.
- **It takes space.** On Linux with Btrfs or XFS it shares its files with the volume and takes little. On a Mac, on
  Windows, and on Linux with ext4 it takes as much as the volume. Nothing deletes snapshots but you: **Delete…**
  beside one, or **Delete its snapshots, too** when you delete the volume.
- **It is no backup.** It is on the same disk as the volume. Nor does it help with a new major version of a
  database, which does not open the files of the one before: for that use the database's own export, such as
  `pg_dump`.

### While containers write to it

A copy is to be of one moment, or a database may not open it. So the containers that write to the volume stand
still while it is copied, for some seconds at most. The copy is as a power cut would leave it, which databases can
start from. If the volume is larger than 1 GB and has to be copied in full, hideCore asks what they do:

- **Stop and Start Again:** the safest copy.
- **Pause:** they stand still. It is given up if it takes longer than 30 seconds. A container that Docker
  deletes when it stops (`--rm`) can only be paused.

If a container writes to other volumes too, hideCore names them: they are not in this copy. A database whose
journal is in another volume needs both of the same moment, so stop it before you take them.

**Duplicate…** does the same. An export still asks each time, and lets you leave them running.

## Take a volume to another computer

**Export to a File…**, in the same menu, writes all that is in a volume to one `.tar` file, with its owners
and rights. **Compress it** makes a smaller `.tar.gz`, which takes longer. If you stop it, or it fails, no half
file stays under the name you chose. Only you can read the file: what is in a volume may be secret.

There, press **+** in **Volumes** and **Choose File…**. It takes any `.tar` or `.tar.gz`, not only those of
hideCore, and always makes a new volume: one that is there is never written over.

On Windows, a volume that you export straight to an external disk opens only for you, on this computer: to take
it to another, export it to your own folder and copy the file to the disk.

A copy, an export and an import need no network. Only a volume whose files are on another computer, on NFS for
example, needs a small image to be read: hideCore downloads it for that, and deletes it again afterward.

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

On a Mac and on Linux you do not need to do anything. On a Mac, what you delete in Docker also leaves the disk
of the Mac. On Linux they are plain files.

On Windows, what you delete makes room for new images and volumes, but the file of hideCore's disk stays as
large as it once was. When you want that space for something else, press **Look** at **Disk space** in the
app's settings, and then **Give Back…**. Or in a terminal:

```powershell
hidecore compact
```

Both say how much can go back, and what happens, before they ask you to go on:

- First it tells Windows what is free in the disk. That can take some minutes, while hideCore goes on running.
  Press **Cancel** there, or Ctrl+C in the terminal, and everything stays as it is.
- Then hideCore stops, with all that runs in it. Afterwards the containers with a restart policy and the
  machines that are kept running come back.
- Before the disk is touched, it copies the disk's file to a drive with room for it, beside it if there is
  room. If Windows damaged the disk on the way, the copy would still be there. The copy takes most of the
  time.
- If all went well, it deletes the copy once hideCore runs again. Before that it looks whether every
  container, image, volume and machine is there by its name, whether Linux can read the name, owner and size of
  every file, and whether it found no new errors in the disk. It does not compare what is in the files.
- Do not shut Windows down until it is done. hideCore cannot hold that up. `hidecore stop`, an update and
  Ctrl+C in the terminal do not stop it halfway.
- The copy has all that is in your volumes. On another drive only you can open it on this computer, but that
  drive may not be encrypted as `C:` is. A drive that does not keep who may open a file, such as one with
  exFAT, is only taken if you name it.
- If no drive has the room, you can go on without a copy, but only if you say so: with a switch of its own in
  the app, and by typing more than one word in the terminal. To choose another folder, use `--copy-to FOLDER`
  in the terminal. With `--yes` nothing is asked, so the copy only goes beside the disk, unless you name a
  folder.
- New terminals of your other distributions wait for some seconds. What runs in them goes on.

It needs WSL 3.0.1 or newer, and says so if yours is older. If you close the terminal once hideCore has
stopped, it goes on. In the app you can go to another page or close the window at any time: it goes on, and
the settings show how far it is, and afterwards what came back.

If less than 1 GB would go back, it says so and does nothing.

If something is wrong afterwards, or Windows did not say that it worked, hideCore says where the copy is and
leaves it there. `hidecore status` says it too. Once you have seen that nothing is missing, delete that file.
Until then hideCore does not compact the disk again. Its name is `hideCore-disk-`, a number and `.vhdx`. To go
back to it, stop hideCore, and put the copy in the place of `ext4.vhdx` in `%LOCALAPPDATA%\hideCore\wsl`, under
that name.

Everything is in `~/.hidecore`. On a Mac its two disks, for Docker and for Linux machines, take only what they use, and
each may grow to 64 GiB:
[raise that](settings.md#processors-memory-and-disk) if you need more.
[Settings](settings.md#processors-memory-and-disk) changes that.
