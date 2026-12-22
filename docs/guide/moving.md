# Coming from another engine

You can copy images and volumes into hideCore, or run both engines side by side. The other one keeps
everything.

## Copy in the app

The first page offers each engine it finds. It is also at Settings, **Welcome page**. Press
**See What There Is**, look at the list, then **Copy**. You can stop at any time: what is whole stays, and
the next copy brings the rest.

If the other engine is not running, open it first.

## Copy in a terminal

See what would be copied:

```bash
hidecore migrate --from docker-desktop --dry-run
```

Copy it:

```bash
hidecore migrate --from docker-desktop
```

It is `docker-desktop`, `orbstack`, `colima`, `rancher-desktop`, or the name of any Docker context:
`docker context ls` lists them.

## What is copied

- **Images** that have a tag.
- **Volumes**, with their owners, permissions and times. Those that Docker named by itself only with
  `--anonymous-volumes`.

Nothing that is already in hideCore is overwritten.

Containers, networks and the build cache are not copied. Make the containers again in hideCore, from the
project's folder:

```bash
docker compose up -d
```

**Stop what writes to a volume first**, a database above all. The copy of a volume in use may catch a write
halfway, and hideCore warns about it.

The copy takes disk space a second time, until you delete the images and volumes in the other engine.

## Run both

They do not get in each other's way. hideCore has its own socket and its own Docker context, and commands
go to the one you choose:

```bash
docker context use hidecore
```

```bash
docker context use default
```

`docker context ls` marks the one in use. For one command: `docker --context hidecore ps`.

What they share is your computer: a port that one has published is taken for the other.

If `DOCKER_HOST` is set in your shell, Docker ignores the context. Remove it.
