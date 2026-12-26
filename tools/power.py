"""Помощник check_power.py с правами администратора: служба звука и часы. Здесь же настоящий сон.

    python tools/power.py СЕКУНД

Сама проверка идёт в сеансе человека без этих прав и кладёт просьбу в `target/power/ask.json`. Помощник выполняет только то,
что есть в `DO`, сам выходит через СЕКУНД и всегда возвращает часы на место.
"""
import ctypes
import json
import pathlib
import subprocess
import sys
import time
from ctypes import wintypes
from datetime import datetime, timedelta, timezone

DIR = pathlib.Path(__file__).resolve().parent.parent / "target" / "power"
kernel32, user32 = ctypes.WinDLL("kernel32", use_last_error=True), ctypes.WinDLL("user32")


class SystemTime(ctypes.Structure):
    _fields_ = [(n, wintypes.WORD) for n in ("year", "month", "weekday", "day", "hour", "minute", "second", "ms")]


# настоящее время по счётчику, который перевод часов не замечает
BASE = (datetime.now(timezone.utc), time.perf_counter())
shifted = False


def clock(shift):
    """Часы уходят от настоящего времени на `shift` секунд, 0 — возвращаются."""
    global shifted
    t = BASE[0] + timedelta(seconds=time.perf_counter() - BASE[1] + shift)
    if not kernel32.SetSystemTime(ctypes.byref(SystemTime(t.year, t.month, 0, t.day, t.hour, t.minute, t.second, t.microsecond // 1000))):
        raise ctypes.WinError(ctypes.get_last_error())
    shifted = bool(shift)


def audio(_):
    """Служба звука Windows перезапускается: её нет секунду-другую."""
    subprocess.run(["powershell", "-NoProfile", "-Command", "Restart-Service audiosrv -Force"], check=True, timeout=60)


DO = {"clock": clock, "audio": audio}


def answer(what):
    tmp = DIR / "done.tmp"
    tmp.write_text(json.dumps({"n": asked["n"], **what}, ensure_ascii=False), "utf-8")
    for _ in range(50):
        try:
            return tmp.replace(DIR / "done.json")
        except PermissionError:  # проверка как раз читает прежний ответ
            time.sleep(0.02)


def nap():
    """Усыпляет компьютер, как кнопка питания. Экран сначала включается: погашенный уже не погасить.
    Просыпается он только от клавиши, мыши или кнопки питания: будильник Windows во сне замораживает вместе со всем сеансом."""
    user32.mouse_event(1, 1, 0, 0, 0)
    time.sleep(3)
    user32.PostMessageW(wintypes.HWND(0xFFFF), 0x0112, wintypes.WPARAM(0xF170), wintypes.LPARAM(2))


def main():
    global asked
    DIR.mkdir(parents=True, exist_ok=True)
    for name in ("ask.json", "done.json"):
        (DIR / name).unlink(missing_ok=True)
    (DIR / "ready").write_text("", "utf-8")
    end, seen = time.perf_counter() + float(sys.argv[1]), 0
    try:
        while time.perf_counter() < end:
            time.sleep(0.05)
            try:
                asked = json.loads((DIR / "ask.json").read_text("utf-8"))
            except (OSError, ValueError):
                continue
            if asked["n"] == seen:
                continue
            seen = asked["n"]
            try:
                DO[asked["do"]](asked.get("arg"))
                answer({"ok": True})
            except Exception as e:  # noqa: BLE001 — причину увидит проверка
                answer({"error": f"{type(e).__name__}: {e}"})
    finally:
        if shifted:
            clock(0)
        (DIR / "ready").unlink(missing_ok=True)


def ask(do, arg=None, seconds=60):
    """Просьба из проверки."""
    assert (DIR / "ready").exists(), "помощник не запущен: python tools/power.py 600 с правами администратора"
    n = time.time_ns()
    tmp = DIR / "ask.tmp"
    tmp.write_text(json.dumps({"n": n, "do": do, "arg": arg}), "utf-8")
    tmp.replace(DIR / "ask.json")
    end = time.perf_counter() + seconds
    while time.perf_counter() < end:
        time.sleep(0.05)
        try:
            done = json.loads((DIR / "done.json").read_text("utf-8"))
        except (OSError, ValueError):
            continue
        if done["n"] == n:
            assert "error" not in done, f"{do}: {done['error']}"
            return done
    raise AssertionError(f"{do}: помощник не ответил за {seconds} с")


if __name__ == "__main__":
    main()
