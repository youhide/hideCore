# The command line

Containers are for `docker`. `hidecore` is for hideCore itself.

It is there in every terminal opened after hideCore's first start. If yours does not find it, it is
`~/.hidecore/bin/hidecore`, and on Windows `%LOCALAPPDATA%\Programs\hideCore\bin\hidecore.exe`.

## Start, stop and look

| Command | What it does |
| --- | --- |
| `hidecore start` | Starts hideCore, now and [at every login](settings.md#the-app) |
| `hidecore stop` | Stops it and everything in it, until the next `start` |
| `hidecore restart` | Stops it and starts it again, with what `config.toml` holds now. If something is wrong in that file, it says so and stops nothing |
| `hidecore status` | Whether it runs, what runs in it, and which engine Docker commands use |
| `hidecore status --memory` | The same, and where the memory goes |
| `hidecore logs` | What hideCore wrote down. `--follow` goes on printing |
| `hidecore logs --vm` | What Linux and Docker wrote down. On Linux and Windows it is `--engine` |
| `hidecore compact` | On Windows: gives back the space that hideCore's disk no longer needs, [after asking](images-volumes.md#get-the-space-back). hideCore stops meanwhile |
| `hidecore config` | Opens [config.toml](settings.md#the-configuration-file) and checks it |

**What a stop does.** `hidecore stop` ends all containers, and hideCore does not start at your next login. Closing the
window or quitting the app stops no container. On Windows, `wsl --shutdown` ends hideCore's containers too, with
all your distributions: the next `docker` command starts hideCore's engine again.

If you stop a `docker compose` that the app runs for you, it is asked to end, and tidies up after itself. On Windows
it ends at once, and containers that it had begun may stay. `docker compose down`, in the project's folder, removes
them.

## Bring images and volumes

| Command | What it does |
| --- | --- |
| `hidecore migrate --from ENGINE` | [Copies them](moving.md#copy-in-a-terminal) from another engine |
| `… --dry-run` | Says what would be copied |
| `… --anonymous-volumes` | Also the volumes that Docker named by itself |

## Linux machines

[Linux machines](machines.md) explains them.

| Command | What it does |
| --- | --- |
| `hidecore machine create NAME` | Makes one. `--distro`, `--share`, `--no-share`, `--no-ports`, `--keep-running`, `--virtual-machines` and on Linux `--no-windows` choose |
| `hidecore machine allow` | On Linux, sets user IDs aside for machines, which asks for your password once |
| `hidecore machine list` | Those there are, their ports, and who uses them |
| `hidecore machine set NAME WHAT VALUE` | Changes `shares`, `ports`, `keep-running`, `virtual-machines`, `devices`, `commands` or, on Linux and on a Mac, `windows` |
| `hidecore machine start NAME` | Starts it |
| `hidecore machine stop NAME` | Turns it off |
| `hidecore machine snapshot NAME [SNAPSHOT]` | Keeps its files as they are now. `--stop` shuts it down for that without asking, where the disk needs it |
| `hidecore machine snapshots NAME` | Its snapshots, when they were taken and their sizes |
| `hidecore machine back NAME SNAPSHOT` | Has its files be as they were then, after asking. `--keep` keeps it as it is now, too |
| `hidecore machine copy NAME SECOND` | Makes a second machine of it, or `--from` a snapshot |
| `hidecore machine forget NAME SNAPSHOT` | Deletes a snapshot, after asking |
| `hidecore machine delete NAME` | Deletes it and everything in it, after asking |
| `hidecore shell NAME` | A shell in it |
| `hidecore shell NAME COMMAND` | One program in it. It ends as that program does, so scripts can use it |
| `hidecore shell --root NAME` | The same as its `root`, with or without a command |
| `hidecore ssh setup` | Lets `ssh` reach machines as `NAME.hidecore` |

## Snapshots of volumes

| Command | What it does |
| --- | --- |
| `hidecore volume snapshot VOLUME [SNAPSHOT]` | [Keeps its files](images-volumes.md#keep-a-volume-as-it-is-now-and-go-back) as they are now. `--stop` or `--pause` says what the containers that write to it do meanwhile |
| `hidecore volume snapshots [VOLUME]` | The snapshots of one or of all, also of deleted volumes |
| `hidecore volume back VOLUME SNAPSHOT` | Has its files be as they were then, after asking. `--keep` keeps it as it is now, too |
| `hidecore volume copy VOLUME SECOND` | Makes a second volume of it, or `--from` a snapshot |
| `hidecore volume forget VOLUME SNAPSHOT` | Deletes a snapshot, after asking |

## Boards and serial adapters

On a Mac. See [Boards and serial adapters](devices.md).

| Command | What it does |
| --- | --- |
| `hidecore device on` | Lets serial ports go to Linux. `off` keeps all of them here again |
| `hidecore device list` | What is plugged in, who has it, and its names here and in Linux |
| `hidecore device give DEVICE` | Gives one to Linux, now and whenever it is plugged in |
| `hidecore device take DEVICE` | Takes it back |

## Kubernetes

[Kubernetes](kubernetes.md) explains it.

| Command | What it does |
| --- | --- |
| `hidecore kubernetes on` | Turns it on. The first time downloads it |
| `hidecore kubernetes status` | Whether it is on, its pods, where its services answer, and how much room it takes |
| `hidecore kubernetes off` | Turns it off, and keeps the cluster and its volumes |
| `hidecore kubernetes off --delete` | Deletes them too, after asking |
| `hidecore kubernetes delete` | The same, for a cluster that is off |

`--yes` answers what they ask.

## Remove

| Command | What it does |
| --- | --- |
| `hidecore delete` | Deletes every container, image, volume and machine, and the Kubernetes cluster, after asking. The settings stay |
| `hidecore leave` | Before you remove the program: stops it and takes its context out of Docker |

[Removing hideCore](removing.md) says when to use which.

## Help

`hidecore help`, and `--help` after any command.
