# Images for another processor

Images are made for Intel and AMD (`amd64`) or for ARM (`arm64`). Those for the other processor run too,
slower: each of their programs is translated while it runs.

On a Mac there is nothing to install. On Linux, hideCore uses the emulator of your computer:

| | |
| --- | --- |
| Debian 13, Ubuntu 26.04 | `sudo apt install qemu-user-binfmt` |
| Older Debian and Ubuntu, Fedora | the package `qemu-user-static` |

Without it, such a container ends at once with `exec format error`.

## Run one

```bash
docker run --rm --platform linux/arm64 alpine uname -m
```

On a computer with an Intel or AMD processor that says `aarch64`.

In a Compose project:

```yaml
services:
  api:
    image: example/api
    platform: linux/arm64
```

## Build one

```bash
docker buildx build --platform linux/arm64 -t shop:arm64 .
```

It takes longer than for your own processor. Compilers feel it most.

## On Apple silicon

hideCore uses Rosetta for `amd64` images where the Mac has it. Settings, **Linux VM**, has the switch.
Without Rosetta they run emulated. To install it:

```bash
softwareupdate --install-rosetta
```

This is how it is built. hideCore has not run on Apple silicon yet, so nobody has tried it.
