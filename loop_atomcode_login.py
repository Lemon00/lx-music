#!/usr/bin/env python3
"""周期性启动 atomcode login，INTERVAL 秒后结束本轮新起的 atomcode 进程。

关键点：atomcode.exe login 会拉起另一个不带参数的 atomcode.exe（真正的 TUI），
父进程很快退出。因此不能按 Popen 的 PID 杀，必须按进程名快照找出新增进程。

用法：
    python loop_atomcode_login.py          只杀本轮新出现的 atomcode.exe
    python loop_atomcode_login.py --all    每轮杀掉全部 atomcode.exe（清理残留）

按 Ctrl+C 停止。
"""
from __future__ import annotations

import ctypes
import subprocess
import sys
import time
from datetime import datetime
from pathlib import Path

INTERVAL = 3
ATOMCODE = r"D:\Program Files\AtomCode\atomcode.exe"
KILL_ALL = "--all" in sys.argv


def resolve_command() -> list[str]:
    if Path(ATOMCODE).is_file():
        return [ATOMCODE, "login"]
    print(f"错误：找不到 {ATOMCODE}", file=sys.stderr)
    sys.exit(1)


def list_atomcode_pids() -> set[int]:
    """列出所有 atomcode.exe 的 PID。"""
    if sys.platform != "win32":
        return set()
    result = subprocess.run(
        ["tasklist", "/FI", "IMAGENAME eq atomcode.exe", "/FO", "CSV", "/NH"],
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    pids: set[int] = set()
    for line in result.stdout.splitlines():
        cells = [cell.strip('"') for cell in line.split('","')]
        if len(cells) >= 2 and cells[0].lower() == "atomcode.exe":
            try:
                pids.add(int(cells[1]))
            except ValueError:
                pass
    return pids


def save_console_modes() -> list[tuple[int, int]]:
    """保存控制台输入/输出模式，强杀 TUI 后恢复，避免终端卡在 raw 模式。"""
    if sys.platform != "win32":
        return []
    kernel32 = ctypes.windll.kernel32
    saved: list[tuple[int, int]] = []
    for std_handle in (-10, -11):  # STD_INPUT_HANDLE / STD_OUTPUT_HANDLE
        handle = kernel32.GetStdHandle(std_handle)
        mode = ctypes.c_ulong()
        if kernel32.GetConsoleMode(handle, ctypes.byref(mode)):
            saved.append((handle, mode.value))
    return saved


def restore_console_modes(saved: list[tuple[int, int]]) -> None:
    if sys.platform != "win32":
        return
    kernel32 = ctypes.windll.kernel32
    for handle, mode in saved:
        kernel32.SetConsoleMode(handle, mode)


def kill_pids(pids: set[int]) -> None:
    for pid in sorted(pids):
        subprocess.run(
            ["taskkill", "/F", "/T", "/PID", str(pid)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )


def main() -> None:
    cmd = resolve_command()
    while True:
        before = list_atomcode_pids()
        saved_modes = save_console_modes()

        now = datetime.now().strftime("%H:%M:%S")
        print(f"[{now}] 启动: {' '.join(cmd)}", flush=True)
        proc = subprocess.Popen(cmd)
        time.sleep(INTERVAL)

        after = list_atomcode_pids()
        targets = after if KILL_ALL else (after - before)
        if proc.poll() is None:
            targets.add(proc.pid)

        now = datetime.now().strftime("%H:%M:%S")
        print(f"[{now}] 终止 PID: {', '.join(map(str, sorted(targets))) or '无'}", flush=True)
        kill_pids(targets)
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
        restore_console_modes(saved_modes)
        time.sleep(0.3)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        print("\n已手动停止。")
