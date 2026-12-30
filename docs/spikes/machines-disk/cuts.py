#!/usr/bin/env python3
"""Cuts the power of a guest at any moment, thousands of times, from one run of it.

  cuts.py record xfs|ext4 KERNEL    runs power.c in the guest's kernel, in QEMU, whose
                                    `blklogwrites` keeps every write, flush and discard
  cuts.py cut xfs|ext4 KIND COUNT   builds the disk as it was at COUNT moments, mounts it, has
                                    power.c look at it, and lets the file system's own checker look

KIND is what a cut may take:
  guest    the VM ends. macOS still has all it was given, in the order it came.
  mac      macOS ends. What was flushed is there. Of what came after, any part may be.
  drive    the drive loses its cache, flushed or not (ADR 0012): of the last writes, any part.

WORK is a folder with room, best in memory. TOOLS is a folder with Alpine's sbin/mkfs.xfs,
sbin/xfs_repair, sbin/mkfs.ext4 and sbin/e2fsck. Needs root and loop devices."""
import collections, concurrent.futures, mmap, os, random, re, struct, subprocess, sys
from pathlib import Path

WORK = Path(os.environ["WORK"]); TOOLS = os.environ["TOOLS"]; SIZE = 2 << 30; MARKS = 8 << 20
FLUSH, FUA, DISCARD = 1, 2, 4
WINDOW = int(os.environ.get("WINDOW", 400))  # how many writes the drive's cache may lose

def run(*args, **more):
    return subprocess.run([str(a) for a in args], capture_output=True, text=True, errors="replace", **more)
def tool(name, *args):
    return run("chroot", TOOLS, "/sbin/" + name, *args)

def loop(image):
    got = run("losetup", "--find", "--show", "--sizelimit", SIZE - MARKS, image)
    if got.returncode: raise RuntimeError(got.stderr)
    dev = got.stdout.strip(); inside = Path(TOOLS + dev)
    inside.parent.mkdir(exist_ok=True)
    if not inside.exists(): os.mknod(inside, 0o60660, os.stat(dev).st_rdev)
    return dev

# What the file system has is said here, never left to the version of the tool: Alpine's 7.3.0
# turns on `metadir` by itself, which Linux 6.18 calls experimental.
XFS = ["-m", "crc=1,finobt=1,inobtcount=1,rmapbt=1,reflink=1,bigtime=1,metadir=0", "-i", "sparse=1,nrext64=1,exchange=0", "-n", "parent=0"]

def record(fs, kernel):
    base, log = WORK / f"{fs}.base", WORK / f"{fs}.log"
    for file in (base, log): file.unlink(missing_ok=True)
    with open(base, "wb") as f: f.truncate(SIZE)
    dev = loop(base)
    made = tool("mkfs.xfs", "-q", "-K", *XFS, dev) if fs == "xfs" else tool("mkfs.ext4", "-q", "-L",
        "hidecore-data", "-J", "size=128", "-E", "nodiscard,assume_storage_prezeroed=1", dev)
    run("losetup", "-d", dev); assert made.returncode == 0, made.stderr
    disk = WORK / f"{fs}.disk"; run("cp", "--sparse=always", base, disk); log.touch()
    root = WORK / "init"; root.mkdir(exist_ok=True); run("cp", WORK / "power", root / "init")
    for d in ("dev", "proc", "m"): (root / d).mkdir(exist_ok=True)
    packed = run("mkfs.erofs", "--quiet", WORK / "root.img", root); assert packed.returncode == 0, packed.stderr
    out = run("timeout", 900, "qemu-system-x86_64", "-M", "q35", "-cpu", "max", "-smp", 3, "-m", 1024, "-display", "none",
        "-monitor", "none", "-serial", "none", "-no-reboot", "-kernel", kernel,
        "-append", f"console=hvc0 loglevel=4 panic=-1 root=/dev/vda rootfstype=erofs ro init=/init fs={fs} turns={os.environ.get('TURNS', 25)}",
        "-drive", f"file={WORK / 'root.img'},if=none,id=root,format=raw,readonly=on", "-device", "virtio-blk-pci,drive=root",
        "-blockdev", f"driver=blklogwrites,node-name=x,discard=unmap,log-super-update-interval=1,"
        f"file.driver=file,file.filename={disk},file.discard=unmap,log.driver=file,log.filename={log}",
        "-device", "virtio-blk-pci,drive=x", "-device", "virtio-serial-pci", "-chardev", "stdio,id=c",
        "-device", "virtconsole,chardev=c")
    print(out.stdout[-600:], out.stderr[-600:]); os.unlink(disk)
    entries = read(fs); kinds = collections.Counter("discard" if e[2] & DISCARD else "flush" if e[2] & FLUSH and not e[1] else "write" for e in entries)
    print(fs, dict(kinds), f"{sum(e[1] for e in entries if not e[2] & DISCARD) >> 20} MiB written")

def read(fs):
    """Every entry of the log: (offset, length, flags, where its data is)."""
    path = WORK / f"{fs}.log"; f = open(path, "rb"); m = mmap.mmap(f.fileno(), 0, prot=mmap.PROT_READ)
    magic, version, count, sector = struct.unpack_from("<QQQI", m, 0)
    assert magic == 0x6A736677736872 and version == 1, hex(magic)
    at, entries = sector, []
    for _ in range(count):
        s, n, flags, _ = struct.unpack_from("<QQQQ", m, at); at += sector
        entries.append((s * sector, n * sector, flags, at))
        if not flags & DISCARD: at += n * sector
    read.map = m
    return entries

def apply(fd, entry):
    offset, length, flags, at = entry
    if not length: return
    if flags & DISCARD:
        # FALLOC_FL_KEEP_SIZE | FALLOC_FL_PUNCH_HOLE
        import ctypes; libc = apply.libc = getattr(apply, "libc", None) or ctypes.CDLL(None, use_errno=True)
        if libc.fallocate(fd, 3, ctypes.c_long(offset), ctypes.c_long(length)): raise OSError("fallocate")
    else: os.pwrite(fd, read.map[at:at + length], offset)

def facts_of(entries):
    """What each mark says was safe, by the number of its entry."""
    marks = []
    for number, (offset, length, flags, at) in enumerate(entries):
        if flags & DISCARD or offset < SIZE - MARKS: continue
        for page in range(0, length, 4096):
            _, what, which, turn = struct.unpack_from("<QQQQ", read.map, at + page); marks.append((number, what, which, turn))
    return marks

def write_facts(path, marks, safe):
    append, pages, kept, back = -1, {}, None, 0
    for number, what, which, turn in marks:
        if number > safe: break
        if what == 1: append = which
        elif what == 2: pages[which] = turn
        elif what == 3: kept = which
        elif what == 4: kept = None
        elif what == 5: back = which
    with open(path, "w") as f:
        print("append", append, 0, file=f); print("back", back, 0, file=f)
        if kept: print("kept", kept, 0, file=f)
        for page, turn in pages.items(): print("page", page, turn, file=f)

def look(fs, image, name, facts):
    """Mounts it as the agent would, looks, and lets the checker look. Returns what it found."""
    dev = loop(image); mnt = WORK / f"at-{name}"; mnt.mkdir(exist_ok=True); said = []
    # Several copies of one disk are mounted at once here, which XFS refuses for their UUID.
    options = "noatime,discard" + (",nouuid" if fs == "xfs" else "")
    try:
        if fs == "ext4":
            fixed = tool("e2fsck", "-p", dev)
            if fixed.returncode not in (0, 1, 2): return ["e2fsck -p gives up", fixed.stdout[-300:]]
            if fixed.returncode: said.append("e2fsck repaired more than its journal")
        mounted = run("mount", "-t", fs, "-o", options, dev, mnt)
        if mounted.returncode:
            said += ["does not mount", mounted.stderr.strip()[-200:]]
            if fs == "xfs":
                again = tool("xfs_repair", dev)
                said.append("xfs_repair: " + ("asks for -L" if again.returncode == 2 else f"ends with {again.returncode}"))
                if again.returncode == 2: said.append(f"xfs_repair -L ends with {tool('xfs_repair', '-L', dev).returncode}")
                if run("mount", "-t", fs, "-o", options, dev, mnt).returncode == 0:
                    said.append("after it: " + run(WORK / "power", "check", mnt, facts).stdout.strip()[:120]); run("umount", mnt)
            return said
        seen = run(WORK / "power", "check", mnt, facts).stdout.strip()
        if not seen.startswith("WHOLE"): said.append(seen[:200] or "the check ended without a word")
        # And it can be written to.
        (mnt / "after").write_bytes(os.urandom(100000))
        if run("umount", mnt).returncode: raise RuntimeError("umount")
        clean = tool("xfs_repair", "-n", dev) if fs == "xfs" else tool("e2fsck", "-fn", dev)
        if clean.returncode: said += ["the checker finds errors", (clean.stdout + clean.stderr)[-400:]]
        return said
    finally: run("umount", mnt); run("losetup", "-d", dev)

def some(fs, kind, moments, name, seed):
    """Cuts at these moments, which go up, on one image that grows with them."""
    entries = read(fs); marks = facts_of(entries); chance = random.Random(seed); results = []
    image, cut = WORK / "clone" / f"{name}.img", WORK / "clone" / f"{name}.cut"; facts = WORK / f"{name}.facts"
    run("cp", "--reflink=always", WORK / "clone" / f"{fs}.base", image); fd = os.open(image, os.O_RDWR); done = 0
    flushes = [n for n, e in enumerate(entries) if e[2] & (FLUSH | FUA)]
    for moment in moments:
        if kind == "guest": sure = moment
        elif kind == "mac": sure = max([f for f in flushes if f < moment], default=0)
        else: sure = max(moment - WINDOW, 0)
        while done < sure: apply(fd, entries[done]); done += 1
        os.fsync(fd); run("cp", "--reflink=always", image, cut)
        # Of the rest any part, sometimes nearly all or nearly none.
        part = chance.choice([0.05, 0.3, 0.5, 0.7, 0.95])
        if sure < moment:
            other = os.open(cut, os.O_RDWR)
            for entry in entries[sure:moment]:
                if chance.random() < part: apply(other, entry)
            os.close(other)
        # A note comes after the flush that it tells of. Where flushes hold, so does it.
        write_facts(facts, marks, moment - 1 if kind != "drive" else max(sure - 1, 0))
        results.append((moment, look(fs, cut, name, facts)))
    os.close(fd); image.unlink(); cut.unlink()
    return results

def cut(fs, kind, count):
    entries = read(fs); marks = facts_of(entries)
    first = next(n for n, what, _, _ in marks if what == 7); last = next(n for n, what, _, _ in marks if what == 8)
    seed = int(os.environ.get("SEED", 1)); moments = sorted(random.Random(seed).sample(range(first + 1, last + 1), min(count, last - first)))
    shared = WORK / "clone"; shared.mkdir(exist_ok=True)
    if not os.path.ismount(shared):
        with open(WORK / "clone.img", "wb") as f: f.truncate(9 << 30)
        run("mkfs.xfs", "-q", WORK / "clone.img", check=True); run("mount", "-o", "loop,discard,noatime", WORK / "clone.img", shared, check=True)
    run("cp", "--sparse=always", WORK / f"{fs}.base", shared / f"{fs}.base", check=True)
    workers = 4; size = -(-len(moments) // workers); parts = [moments[i:i + size] for i in range(0, len(moments), size)]
    with concurrent.futures.ProcessPoolExecutor(workers) as pool:
        futures = [pool.submit(some, fs, kind, part, f"{fs}-{kind}-{n}", seed * 100 + n) for n, part in enumerate(parts)]
        results = [r for f in futures for r in f.result()]
    bad = [r for r in results if r[1]]
    def kind_of(said):
        said = re.sub(r"\d+", "N", re.sub(r"\(.*\)", "", said)).strip()
        if "page N" in said or "manifest" in said or "bytes" in said or "not back" in said: return "a file that was being written"
        return re.sub(r"BROKEN |^/.*/", "", said)
    kinds = collections.Counter(kind_of(s) for r in bad for s in r[1] if not s.startswith(("Phase", " ")) and "\n" not in s)
    print(f"{fs}, {kind}: {len(results)} cuts, {len(results) - len(bad)} whole", dict(kinds) or "")
    for moment, said in bad[:int(os.environ.get("SHOW", 5))]: print("  at", moment, said)

if __name__ == "__main__":
    if sys.argv[1] == "record": record(sys.argv[2], sys.argv[3])
    else: cut(sys.argv[2], sys.argv[3], int(sys.argv[4]))
