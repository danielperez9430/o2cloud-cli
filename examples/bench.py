#!/usr/bin/env python3
"""Time an o2cloud binary (built with --features bench) against the mock
account of examples/bench_server.rs: wall time and peak memory (macOS
`/usr/bin/time -l`). To compare two versions, build each with
`cargo build --release --features bench --example bench_server` and run:

    python3 -I examples/bench.py <o2cloud> <bench_server> <label> <workdir> [files]

`workdir` is created for the run and deleted after: it must not exist.
Results are appended to `bench-results.jsonl` in the current directory.
"""
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import time

BIN, SERVER, LABEL, WORK = sys.argv[1], sys.argv[2], sys.argv[3], os.path.abspath(sys.argv[4])
FILES = sys.argv[5] if len(sys.argv) > 5 else "300000"
assert not os.path.exists(WORK), "the work dir must not exist: it is deleted after the run"
MIRROR_FILES, MIRROR_MTIME = 5000, 1_700_000_000  # as in bench_server.rs

os.makedirs(WORK)
state = os.path.join(WORK, "state")
srv = subprocess.Popen([SERVER, state, FILES], stdout=subprocess.PIPE, text=True)
uri = srv.stdout.readline().strip()
assert uri.startswith("http://127.0.0.1:"), uri

# The local copy of /Mirror, as the mock lists it.
mirror = os.path.join(WORK, "Mirror")
for i in range(MIRROR_FILES):
    d = os.path.join(mirror, f"m{i % 50:02}")
    os.makedirs(d, exist_ok=True)
    p = os.path.join(d, f"f{i:05}.txt")
    with open(p, "wb") as f:
        f.write(b"x" * (i % 1000 + 1))
    os.utime(p, (MIRROR_MTIME, MIRROR_MTIME))

ENV = {"PATH": os.environ["PATH"], "O2CLOUD_TEST_SERVER": uri, "O2CLOUD_TEST_DIR": state,
       "O2CLOUD_LOG_FILE": "0", "NO_COLOR": "1", "HOME": WORK}


def run(args, env=None):
    e = dict(ENV)
    e.update(env or {})
    t = time.perf_counter()
    p = subprocess.run(["/usr/bin/time", "-l", BIN] + args, env=e, cwd=WORK,
                       stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    dt = time.perf_counter() - t
    if p.returncode != 0:
        raise SystemExit(f"{args} failed ({p.returncode}): {p.stderr[-800:]}")
    rss = int(re.search(r"(\d+)\s+maximum resident set size", p.stderr).group(1))
    return dt, rss


res = {}


def bench(name, args, n, env=None):
    runs = [run(args, env) for _ in range(n)]
    ts = [r[0] for r in runs]
    res[name] = {"median_s": round(statistics.median(ts), 3), "min_s": round(min(ts), 3),
                 "max_rss_mb": round(max(r[1] for r in runs) / 1e6, 1)}
    print(f"{name:34s} {res[name]['median_s']:7.3f}s  (min {res[name]['min_s']:.3f})"
          f"  {res[name]['max_rss_mb']:7.1f} MB", flush=True)


try:
    bench("ls -a --json, no cache", ["ls", "-a", "--json"], 3, {"O2CLOUD_CACHE": "0"})
    run(["ls", "-a"])  # fill the cache
    bench("ls -a --json, cache", ["ls", "-a", "--json"], 5)
    bench("ls -a (table), cache", ["ls", "-a"], 5)
    bench("ls /D000/S000, cache", ["ls", "/D000/S000"], 5)
    bench("ls /D000/S000 --folder-only", ["ls", "/D000/S000", "--folder-only"], 5)
    bench("ls -a -s added -r --limit 20", ["ls", "-a", "-s", "added", "-r", "--limit", "20"], 5)
    bench("find IMG_00012, cache", ["find", "IMG_00012"], 5)
    bench("upload-dir 5k --update --dry-run", ["upload-dir", "Mirror", "--update", "--dry-run"], 3)
    bench("upload-dir 5k --update (no changes)", ["upload-dir", "Mirror", "--update", "-q"], 3)
finally:
    srv.kill()
    shutil.rmtree(WORK, ignore_errors=True)

ver = subprocess.run([BIN, "--version"], capture_output=True, text=True).stdout.strip()
with open("bench-results.jsonl", "a") as f:
    f.write(json.dumps({"label": LABEL, "version": ver, "files": FILES,
                        "at": time.strftime("%Y-%m-%dT%H:%M:%S"), "results": res}) + "\n")
