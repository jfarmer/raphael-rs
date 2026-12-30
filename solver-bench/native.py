"""Run one fresh process per solver and scenario on macOS, retaining it for one repeat."""
import ctypes
import json
import os
import platform
import select
import subprocess
import sys
import time
from pathlib import Path

from scenarios import decode, schedule

rusage = ctypes.CDLL(None, use_errno=True).proc_pid_rusage
rusage.argtypes = (ctypes.c_int, ctypes.c_int, ctypes.c_void_p)
rusage.restype = ctypes.c_int


def counters(pid):
    data = (ctypes.c_uint64 * 64)()
    if rusage(pid, 4, data):
        raise OSError(ctypes.get_errno(), "proc_pid_rusage")
    return data[31], data[30]


def read(proc):
    if not select.select([proc.stdout], [], [], 360)[0]:
        proc.kill()
        raise TimeoutError(proc.args)
    line = proc.stdout.readline().strip()
    if not line:
        raise RuntimeError(f"No response from {proc.args}")
    return line


def trial(directory, task):
    binary = directory / (task["version"] + ".bin")
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        assert read(proc) == "ready"
        results = []
        for _ in range(2):
            before, _ = counters(proc.pid)
            proc.stdin.write(task["settings"] + "\n")
            proc.stdin.flush()
            value = decode(read(proc))
            after, footprint = counters(proc.pid)
            results.append(dict(value, instructions=after - before, footprint=footprint))
        proc.stdin.close()
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = os.waitstatus_to_exitcode(status)
        assert proc.returncode == 0
    return dict(task, results=results, peak_rss=usage.ru_maxrss, cpus=os.cpu_count(),
                machine=platform.machine(), timestamp=time.time())


if __name__ == "__main__":
    directory = Path(sys.argv[1]).resolve()
    with Path(sys.argv[2]).open("x", buffering=1) as output:
        for r in range(3):
            start = time.monotonic()
            for n, task in enumerate(schedule(r), 1):
                row = trial(directory, task)
                output.write(json.dumps(row) + "\n")
                if n % 100 == 0 or n == 1:
                    print(r, n, f"{time.monotonic()-start:.2f}s", row["results"][0]["workers"], flush=True)
