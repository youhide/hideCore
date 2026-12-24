# Builds

**Builds** has what is built now and what was built before, by the app, `docker build` or Compose, with each step
and what it wrote.

## Build a folder

Press **+** and fill in:

- **Folder**: what the Dockerfile can copy from.
- **Dockerfile**: only if it has another name or is somewhere else.
- **Name**: of the image, such as `shop:1`. If another image has the name, hideCore asks before it takes it.
- **Processors**: this computer's, [another](processors.md), or both in one image.
- **Arguments**: a value for each `ARG` of the Dockerfile.

It is the same as this in a terminal:

```bash
docker build --tag shop:1 --build-arg VERSION=2 .
```

The steps show beside the list. **Stop** ends the build. You can go on with something else meanwhile, but keep
hideCore open until it is done.

### Arguments are no place for secrets

Whoever has the image can read the arguments it was built with. hideCore leaves values that look like a password or a
key out of the output and out of its errors, but it cannot take them out of the image. The Dockerfile's own
[secrets](https://docs.docker.com/build/building/secrets/) are made for that.

## Build it again

The menu under the right button has more:

- **Build Again** does the same once more, with the same arguments, and what is in the folder now. It is off for a
  build that did not come from a folder on this computer.
- **Show Image** goes to the image that it made.
- **Output** has the steps, and **Copy All** under them copies everything.
- **Open Folder** opens the folder on your computer.

Deleting a build takes it out of the list. Its image stays.

## The cache

Docker keeps the result of each step, so that the next build is faster. **Build Cache…**, under the list, says how much
that is. **Clear Cache** deletes it: the next build of each folder then does all of its steps again.

Much of it may be in your images too. That part comes back once you delete those as well.
