#!/usr/bin/env python3
"""Measures OCI runtimes in turns, on an engine started by engine.sh (ADR 0036).

Usage: measure.py DIR alone|memory|run|exec|stays [ROUNDS] [RUNTIME...] > result.json

alone  create, start and delete by the runtime itself, with the config.json
       that Docker writes
memory what a cgroup with all the processes of `create` takes at its peak, the
       kernel's memory for them included, the program's own file not
run    docker run --rm IMAGE true
exec   docker exec CONTAINER true
stays  what 30 idle containers leave behind, in turns

Each round goes over all runtimes, starting with another one each time. The
first five rounds are dropped. Every sample goes to the result.
"""
import ctypes, glob, json, os, shutil, statistics, subprocess, sys, time

DIR, WHAT = sys.argv[1], sys.argv[2]
ROUNDS = int(sys.argv[3]) if len(sys.argv) > 3 else 100
RUNTIMES = sys.argv[4:] or ["runc-docker", "runc", "crun", "youki"]
IMAGE, WARMUP = "busybox:1.37", 5
DOCKER = [f"{DIR}/docker/docker", "-H", f"unix://{DIR}/run/docker.sock"]
MEMORY = f"{DIR}/run/memory"
samples = {name: {} for name in RUNTIMES}


def docker(*args):
    return subprocess.run([*DOCKER, *args], check=True, capture_output=True, text=True).stdout.strip()


def timed(argv):
    """The milliseconds that a command takes, which must work."""
    begin = time.perf_counter()
    child = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                             stderr=subprocess.DEVNULL)
    _, status = os.waitpid(child.pid, 0)
    spent = (time.perf_counter() - begin) * 1000
    child.returncode = status
    if status:
        sys.exit(f"failed ({status}): {argv}")
    return spent


def keep(name, round_, **values):
    if round_ >= WARMUP:
        for key, value in values.items():
            samples[name].setdefault(key, []).append(round(value, 3))


def rounds(work):
    for round_ in range(ROUNDS + WARMUP):
        for turn in range(len(RUNTIMES)):
            work(RUNTIMES[(round_ + turn) % len(RUNTIMES)], round_)


def config():
    """The config.json that Docker wrote for a container, for `true`."""
    ident = docker("run", "-d", "--runtime", f"try-{RUNTIMES[0]}", IMAGE, "sleep", "100")
    found = glob.glob(f"{DIR}/run/exec/containerd/**/{ident}/config.json", recursive=True)
    spec = json.load(open(found[0]))
    for mount in spec["mounts"]:  # hosts, hostname and resolv.conf end with the container
        if mount["type"] == "bind":
            mount["source"] = shutil.copy(mount["source"], f"{DIR}/run/bundle/")
    docker("rm", "-f", ident)
    spec["root"]["path"] = "rootfs"
    spec["process"]["args"] = ["true"]
    spec["linux"]["resources"].pop("blockIO", None)
    return spec


def alone():
    if "IN_ENGINE" not in os.environ:  # its mounts: a version 2 cgroup tree
        pid = open(f"{DIR}/run/pid").read().strip()
        os.environ["IN_ENGINE"] = "1"
        os.execvp("nsenter", ["nsenter", "-t", pid, "-m", sys.executable, os.path.abspath(__file__), *sys.argv[1:]])
    bundle = f"{DIR}/run/bundle"
    shutil.rmtree(bundle, ignore_errors=True)
    os.makedirs(f"{bundle}/rootfs")
    ident = docker("create", IMAGE)
    tar = subprocess.Popen([*DOCKER, "export", ident], stdout=subprocess.PIPE)
    subprocess.run(["tar", "-x", "-C", f"{bundle}/rootfs"], stdin=tar.stdout, check=True)
    docker("rm", ident)
    spec = config()
    # The container's process comes to us when the runtime ends.
    ctypes.CDLL(None).prctl(36, 1, 0, 0, 0)  # PR_SET_CHILD_SUBREAPER

    def one(name, round_):
        ident = f"b{round_}-{name}"
        spec["linux"]["cgroupsPath"] = f"/bench/{ident}"
        json.dump(spec, open(f"{bundle}/config.json", "w"))
        runtime = [f"{DIR}/rt/{name}", "--root", f"{DIR}/run/state-{name}"]
        group = f"{MEMORY}/oci-{ident}"
        enter = []
        if WHAT == "memory":  # a shell enters the group and becomes the runtime
            os.makedirs(group, exist_ok=True)
            enter = ["sh", "-c", 'echo $$ > "$0/cgroup.procs"; exec "$@"', group]
        pid_file = f"{DIR}/run/bundle/pid"
        create = timed([*enter, *runtime, "create", "--bundle", bundle, "--pid-file", pid_file, ident])
        pid = int(open(pid_file).read())
        if enter:
            peak = int(open(f"{group}/memory.max_usage_in_bytes").read()) / 1024
        begin = time.perf_counter()
        start = timed([*runtime, "start", ident])
        os.waitpid(pid, 0)
        whole = (time.perf_counter() - begin) * 1000
        delete = timed([*runtime, "delete", ident])
        if enter:
            os.rmdir(group)
            keep(name, round_, create_peak_kib=peak)
        else:
            keep(name, round_, create_ms=create, start_ms=start, start_to_exit_ms=whole,
                 delete_ms=delete, all_ms=create + whole + delete)
    rounds(one)


def run():
    rounds(lambda name, round_: keep(name, round_, run_ms=timed(
        [*DOCKER, "run", "--rm", "--runtime", f"try-{name}", IMAGE, "true"])))


def exec_():
    box = {name: docker("run", "-d", "--init", "--runtime", f"try-{name}", IMAGE, "sleep", "100000")
           for name in RUNTIMES}
    try:
        rounds(lambda name, round_: keep(name, round_, exec_ms=timed(
            [*DOCKER, "exec", box[name], "true"])))
    finally:
        docker("rm", "-f", *box.values())


def stays():
    count = 30

    def available():
        time.sleep(2)
        open("/proc/sys/vm/drop_caches", "w").write("3")
        time.sleep(1)
        return next(int(line.split()[1]) for line in open("/proc/meminfo") if line.startswith("MemAvailable"))

    def one(name, round_):
        before = available()
        boxes = [docker("run", "-d", "--runtime", f"try-{name}", IMAGE, "sleep", "100000") for _ in range(count)]
        after = available()
        shims = []
        for box in boxes:
            pid = docker("inspect", "-f", "{{.State.Pid}}", box)
            shim = open(f"/proc/{pid}/stat").read().rsplit(")", 1)[1].split()[1]
            rollup = open(f"/proc/{shim}/smaps_rollup").read().splitlines()
            shims.append(next(int(line.split()[1]) for line in rollup if line.startswith("Pss:")))
        state = [subprocess.run(["du", "-sk", *glob.glob(f"{DIR}/run/exec/runtime-runc/moby/{box}")],
                                capture_output=True, text=True).stdout.split()[0] for box in boxes[:1]]
        docker("rm", "-f", *boxes)
        keep(name, round_ + WARMUP, per_container_kib=(before - after) / count,
             shim_pss_kib=statistics.mean(shims), state_kib=int(state[0]))
    for round_ in range(ROUNDS):
        for turn in range(len(RUNTIMES)):
            one(RUNTIMES[(round_ + turn) % len(RUNTIMES)], round_)


{"alone": alone, "memory": alone, "run": run, "exec": exec_, "stays": stays}[WHAT]()
summary = {}
for name, values in samples.items():
    summary[name] = {}
    for key, value in values.items():
        cut = statistics.quantiles(value, n=20) if len(value) > 1 else [value[0]] * 19
        summary[name][key] = {"n": len(value), "median": round(statistics.median(value), 2),
                              "p5": round(cut[0], 2), "p25": round(cut[4], 2),
                              "p75": round(cut[14], 2), "p95": round(cut[18], 2)}
        print(f"{WHAT:6} {name:12} {key:24}", summary[name][key], file=sys.stderr)
json.dump({"what": WHAT, "rounds": ROUNDS, "dropped": WARMUP if WHAT != "stays" else 0, "kernel": os.uname().release,
           "summary": summary, "samples": samples}, sys.stdout)
