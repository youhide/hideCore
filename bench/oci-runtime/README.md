# OCI runtimes compared

What [ADR 0036](../../docs/adr/0036-runc-stays-the-oci-runtime.md) rests on. For a Linux
computer that nothing else uses, as root; made for a cloud VM and not for a Mac.

| File | What |
|---|---|
| `engine.sh`, `front.c` | A `dockerd` of its own, with every runtime behind the same small wrapper |
| `measure.py` | Times and memory, the runtimes in turns |
| `works.sh` | What Docker does with a runtime, 68 checks |
| `trial.sh`, `box.c` | `works.sh` in the guest's own system, in QEMU |
| `results/` | Every sample of 2026-12-23, and each check's result |

One folder holds what they need, here `$D`:

- `$D/docker`: Docker's static release, unpacked;
- `$D/rt`: the runtimes, `runc-docker` (that release's own), `runc`, `crun` and `youki`;
- `$D/plugins`: `docker-compose` and `docker-buildx`;
- `$D/images`: `docker save` of `busybox:1.37`, and of an image that starts systemd, named
  `systemd:trial` (it was `jrei/systemd-debian:12`);
- `$D/criu`, if checkpoints are to be tried: Alpine's `criu` with what it needs.

```bash
sh engine.sh $D &                                       # then docker pull busybox:1.37 in it
python3 measure.py $D run 100 > results/run.json        # alone, memory, run, exec, stays
sh trial.sh $D GUEST crun /tmp/crun.log                 # GUEST: kernel and base.img
sh trial.sh $D GUEST crun /tmp/crun-box.log box         # or remap
```

`WHICH="run update"` runs only those checks. The times that `works.sh` prints are an emulated
processor's: they say nothing.
