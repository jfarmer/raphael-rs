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


timebase = (ctypes.c_uint32 * 2)()
if ctypes.CDLL(None).mach_timebase_info(timebase):
    raise RuntimeError("mach_timebase_info")


def counters(pid):
    data = (ctypes.c_uint64 * 64)()
    if rusage(pid, 4, data):
        return 0, 0, 0
    # rusage_info_v4 in sys/resource.h. The first two u64 words hold the UUID.
    cpu_ns = (data[2] + data[3]) * timebase[0] // timebase[1]
    return data[31], data[30], cpu_ns


def read(proc, timeout_s=180):
    if not select.select([proc.stdout], [], [], timeout_s)[0]:
        proc.kill()
        raise TimeoutError(proc.args)
    line = proc.stdout.readline().strip()
    if not line:
        raise RuntimeError(f"No response from {proc.args}")
    return line


def trial(directory, task, timeout_s=480):
    binary = directory / (task["version"] + ".bin")
    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
        assert read(proc) == "ready"
        results = []
        for _ in range(task["solves"]):
            before, _, start_cpu = counters(proc.pid)
            proc.stdin.write(task["settings"] + "\n")
            proc.stdin.flush()
            value = decode(read(proc, timeout_s))
            after, footprint, end_cpu = counters(proc.pid)
            results.append(dict(value, instructions=(after - before) or None, cpu_ns=(end_cpu - start_cpu) or None, footprint=footprint))
        proc.stdin.close()
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = os.waitstatus_to_exitcode(status)
        assert proc.returncode == 0
    return dict(task, results=results, peak_rss=usage.ru_maxrss, cpus=os.cpu_count(),
                process_cpu_s=usage.ru_utime + usage.ru_stime,
                machine=platform.machine(), timestamp=time.time())


if __name__ == "__main__":
    directory = Path(sys.argv[1]).resolve()
    tasks = list(schedule(sys.argv[2]))
    with Path(sys.argv[3]).open("x", buffering=1) as output:
        start = time.monotonic()
        for n, task in enumerate(tasks, 1):
            try:
                row = trial(directory, task)
            except (OSError, AssertionError, RuntimeError, ValueError) as error:
                row = dict(task, error=repr(error))
            output.write(json.dumps(row) + "\n")
            if "error" in row or task["solves"] == 1 or n % 10 == 0 or n == len(tasks):
                print(n, "of", len(tasks), task["id"], task["version"],
                      round(time.monotonic() - start, 1), row.get("error", "ok"), flush=True)
