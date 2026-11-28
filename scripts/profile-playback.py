"""Run the opt-in GTK/audio profile in fresh portable storage (requires psutil).

python scripts/profile-playback.py EXE SOURCE_JS OUTPUT_DIR [REPLAY_SONG_JSON]
CPU is percent of one logical core. Linux reports USS, PSS and RSS separately;
Windows reports private commit and working set. VMS is never private memory.
"""
import ctypes
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import time

import psutil


def thread_names(process):
    if os.name != "nt":
        names = {}
        for thread in process.threads():
            try:
                names[thread.id] = Path(f"/proc/{process.pid}/task/{thread.id}/comm").read_text().strip()
            except OSError:
                pass
        return names
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenThread.argtypes = [ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
    kernel.OpenThread.restype = ctypes.c_void_p
    kernel.GetThreadDescription.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_wchar_p)]
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    kernel.LocalFree.argtypes = [ctypes.c_void_p]
    names = {}
    for thread in process.threads():
        handle = kernel.OpenThread(0x0800, False, thread.id)
        if not handle:
            continue
        value = ctypes.c_wchar_p()
        if kernel.GetThreadDescription(handle, ctypes.byref(value)) == 0:
            names[thread.id] = value.value or str(thread.id)
            kernel.LocalFree(ctypes.cast(value, ctypes.c_void_p))
        kernel.CloseHandle(handle)
    return names


def memory_sample(process):
    memory = process.memory_full_info()
    result = {"working_set_mib": memory.rss / 2**20}
    for attribute, key in (("private", "private_mib"), ("uss", "uss_mib"), ("pss", "pss_mib"), ("swap", "swap_mib")):
        if hasattr(memory, attribute):
            result[key] = getattr(memory, attribute) / 2**20
    if sys.platform.startswith("linux"):
        for line in Path(f"/proc/{process.pid}/status").read_text().splitlines():
            if line.startswith("RssAnon:"):
                result["anonymous_mib"] = int(line.split()[1]) / 1024
                break
    return result


def save_linux_maps(process, output, phase):
    if not sys.platform.startswith("linux"):
        return
    for name in ("smaps", "smaps_rollup", "status", "maps"):
        try:
            (output / f"{phase}-{name}.txt").write_text(Path(f"/proc/{process.pid}/{name}").read_text())
        except OSError:
            pass


def main():
    executable, script, output = [Path(arg).resolve() for arg in sys.argv[1:4]]
    output.mkdir(parents=True, exist_ok=False)
    portable = output / "portable"
    portable.mkdir()
    target = output / executable.name
    shutil.copy2(executable, target)
    env = os.environ.copy()
    if os.name == "nt":
        env["PATH"] = r"D:\msys64\ucrt64\bin;" + env["PATH"]
    if os.name == "nt":
        env.setdefault("GSK_RENDERER", "cairo")
    env["GTK_MEDIA"] = "none"
    for key in list(env):
        if key.startswith("LX_SHOT"):
            del env[key]
    command = [str(target), str(script), os.environ.get("LX_PROFILE_KEYWORD", "夜的钢琴曲五"),
               os.environ.get("LX_PROFILE_PLATFORM", "wy")]
    if len(sys.argv) > 4:
        command.append(str(Path(sys.argv[4]).resolve()))
    rows, names = [], {}
    with (output / "stdout.log").open("w", encoding="utf-8") as stdout, (output / "stderr.log").open("w", encoding="utf-8") as stderr:
        child = subprocess.Popen(command, cwd=output, env=env, stdout=stdout, stderr=stderr,
                                 creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
        process = psutil.Process(child.pid)
        (output / "pid.txt").write_text(str(child.pid))
        started = time.monotonic()
        last_phase = None
        previous = None
        while child.poll() is None:
            time.sleep(1)
            if time.monotonic() - started > 330:
                child.terminate()
                child.wait(timeout=10)
                raise RuntimeError("profile exceeded 330 seconds; see logs")
            try:
                state = json.loads((portable / "phase.json").read_text(encoding="utf-8"))
                phase = state["phase"]
                if phase != last_phase:
                    phase_start = time.monotonic()
                    print(json.dumps(state, ensure_ascii=False), flush=True)
                    last_phase = phase
                    names.update(thread_names(process))
                memory = memory_sample(process)
                cpu = process.cpu_times()
                row = {"phase": phase, "elapsed": time.monotonic() - started,
                       "phase_elapsed": time.monotonic() - phase_start,
                       "cpu_seconds": cpu.user + cpu.system, **memory,
                       "threads": {str(t.id): t.user_time + t.system_time for t in process.threads()}}
                if row["phase_elapsed"] >= 7 and not (output / f"{phase}-smaps.txt").exists():
                    save_linux_maps(process, output, phase)
                if previous:
                    row["cpu_one_core_percent"] = 100 * (row["cpu_seconds"] - previous["cpu_seconds"]) / (row["elapsed"] - previous["elapsed"])
                rows.append(row)
                previous = row
            except (FileNotFoundError, json.JSONDecodeError, psutil.NoSuchProcess):
                pass
        code = child.wait()
    summaries = []
    for phase in dict.fromkeys(r["phase"] for r in rows):
        samples = [r for r in rows if r["phase"] == phase and r["phase_elapsed"] >= 7]
        if len(samples) < 2:
            continue
        first, last = samples[0], samples[-1]
        seconds = last["elapsed"] - first["elapsed"]
        threads = [{"name": names.get(int(tid), tid), "cpu_one_core_percent": 100 * (value - first["threads"][tid]) / seconds}
                   for tid, value in last["threads"].items() if tid in first["threads"]]
        memory_keys = [key for key in first if key.endswith("_mib")]
        summaries.append({"phase": phase, "seconds": seconds,
                          "cpu_one_core_percent": 100 * (last["cpu_seconds"] - first["cpu_seconds"]) / seconds,
                          **{key: statistics.mean(r[key] for r in samples) for key in memory_keys},
                          "threads": len(last["threads"]),
                          "top_threads": sorted(threads, key=lambda t: -t["cpu_one_core_percent"])[:6]})
    result_path = portable / "result.json"
    result = json.loads(result_path.read_text(encoding="utf-8")) if result_path.exists() else {}
    report = {"exit_code": code, "result": result, "platform": platform.platform(),
              "logical_cpus": psutil.cpu_count(),
              "executable_sha256": hashlib.sha256(target.read_bytes()).hexdigest(),
              "source_sha256": hashlib.sha256(script.read_bytes()).hexdigest(),
              "summary": summaries, "samples": rows}
    (output / "metrics.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(summaries, ensure_ascii=False, indent=2), flush=True)
    print((output / "stderr.log").read_text(encoding="utf-8"), flush=True)
    if code or not result.get("ok"):
        raise RuntimeError(f"profile failed: {result}")


if __name__ == "__main__":
    main()
