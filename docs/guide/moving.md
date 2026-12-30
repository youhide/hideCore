# Coming from another engine

You can copy images and volumes into hideCore, or run both engines side by side. The other one keeps
everything.

## Copy in the app

The first page offers to copy from the engine that your Docker commands went to before hideCore. The page
is also at Settings, **General**, **Welcome page**. Press **See What There Is**, look at the list, then **Copy**. You can
stop at any time: what is whole stays, and the next copy brings the rest.

If the other engine is closed, open it first.

## Copy in a terminal

The other engine goes by the name of its Docker context. This lists them:

```bash
docker context ls
```

See what would be copied, with that name in the place of `NAME`:

```bash
hidecore migrate --from NAME --dry-run
```

Copy it:

```bash
hidecore migrate --from NAME
```

On Linux, `default` is the Docker that your distribution's packages install. It lets in only root and the
group `docker`: `hidecore migrate` says how to get in.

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

They do not get in each other's way: each has its own socket and its own Docker context. The first time
hideCore starts, it makes its context the one in use. After that it leaves the choice to you. To go back to
the other engine, press **Switch Back** on the first page, or run, with the name of its context:

```bash
docker context use NAME
```

And to come back to hideCore:

```bash
docker context use hidecore
```

`docker context ls` marks the one in use. For one command: `docker --context NAME ps`.

What they share is your computer: a port that one has published is taken for the other.

If `DOCKER_HOST` is set in your shell, Docker ignores the context. Remove it.
