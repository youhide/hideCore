# Images for another processor

Images are made for Intel and AMD (`amd64`) or for ARM (`arm64`). Those for the other processor run too,
slower: each of their programs is translated while it runs. Images for any other processor, such as
`linux/arm/v7`, `linux/s390x` or `linux/riscv64`, do not run: they end with `exec format error`.

There is nothing to install on a Mac or on Windows, nor on Linux 6.7 or later, as in Debian 13, Ubuntu 24.04 and
current Fedoras. `uname -r` says which Linux you have.

On an older Linux, as in Debian 12, such a container ends at once with `exec format error`, until your
computer has an emulator of its own:

```bash
sudo apt install qemu-user-static
```

It works from then on, without starting hideCore again.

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

In the app, the **+** of **Images** asks for which processor to pull.

## Build one

In the app, the **+** of **Builds** has the processors, and **Both** makes one image for the two. In a terminal:

```bash
docker buildx build --platform linux/arm64 -t shop:arm64 .
```

It takes longer than for your own processor. Compilers feel it most.

## On Apple silicon

hideCore uses Rosetta for `amd64` images where the Mac has it. Settings, **Resources**, has the switch.
Without Rosetta they run emulated. To install it:

```bash
softwareupdate --install-rosetta
```

This is how it is built, but nobody has checked it on Apple silicon yet.
