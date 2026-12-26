"""Долгий прогон одним и тем же Reco: запись на три часа, 500 коротких созвонов подряд и ночь в ожидании.

    python tools/check_long.py [запись] [короткие] [ожидание]     без имён — все три

`RECO_HOURS` (3) — длина записи, `RECO_CALLS` (500) — сколько коротких созвонов, `RECO_UNTIL` (`08:00`) — до какого часа ждать,
`RECO_EVERY` (30) — через сколько секунд замер, `RECO_TOGETHER` (1) — по сколько коротких созвонов сразу. Утечку после созвонов
за полторы минуты покажет ступень «короткие» с `RECO_CALLS=96 RECO_TOGETHER=8`.
Очередь остальных проверок не занимает: рядом с ним можно работать. Звук — тихие щелчки, микрофон открывается, но в файлы не
пишется. Для ночи лучше проводной вывод: наушники без дела отключаются сами. Ход виден в `<папка>/long/samples.jsonl`.
"""
import atexit
import ctypes
import json
import os
import pathlib
import random
import subprocess
import sys
import threading
import time
from ctypes import wintypes
from datetime import datetime, timedelta

import numpy as np

import rules
from check_capture import RATE, WORK, app, call
from check_tray import Reco

HOURS, CALLS = float(os.environ.get("RECO_HOURS") or 3), int(os.environ.get("RECO_CALLS") or 500)
TOGETHER = int(os.environ.get("RECO_TOGETHER") or 1)
UNTIL = os.environ.get("RECO_UNTIL") or "08:00"
EVERY_S = float(os.environ.get("RECO_EVERY") or 30)  # для короткой пробы самой проверки
kernel, user32, psapi, ntdll = (ctypes.WinDLL(n) for n in ("kernel32", "user32", "psapi", "ntdll"))
kernel.OpenProcess.restype = wintypes.HANDLE
for f in (kernel.GetProcessHandleCount, kernel.GetProcessTimes, user32.GetGuiResources, psapi.GetProcessMemoryInfo):
    f.argtypes = None
ntdll.RtlCreateQueryDebugBuffer.restype = ctypes.c_void_p


def heap_kb(pid):
    """Сколько программа занимает в куче на самом деле. Выделенная память для поиска утечек не годится: после созвонов
    Windows держит освобождённое про запас, и она растёт на мегабайты сама."""
    word = lambda at: ctypes.c_uint64.from_address(at).value
    buffer, busy = ntdll.RtlCreateQueryDebugBuffer(0, 0), 0
    try:
        code = ntdll.RtlQueryProcessDebugInformation(pid, 0x14, ctypes.c_void_p(buffer))  # кучи и их блоки
        assert code == 0, f"куча не отвечает: {code & 0xFFFFFFFF:#x}"
        heaps = word(buffer + 112)
        for i in range(ctypes.c_uint32.from_address(heaps).value):
            heap = heaps + 8 + i * 96
            if count := ctypes.c_uint32.from_address(heap + 36).value:
                blocks = np.frombuffer((ctypes.c_uint64 * (count * 4)).from_address(word(heap + 80)), np.uint64).reshape(-1, 4)
                busy += int(blocks[blocks[:, 1] & 1 == 1, 0].sum())  # младший бит — блок занят
        return busy / 1024
    finally:
        ntdll.RtlDestroyQueryDebugBuffer(ctypes.c_void_p(buffer))


class Memory(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("faults", wintypes.DWORD), *((n, ctypes.c_size_t) for n in (
        "peak", "ram", "a", "b", "c", "d", "paged", "peak_paged", "private"))]


class Watch:
    """Раз в полминуты записывает память, процессор и число открытых объектов программы."""

    def __init__(self, reco):
        self.reco, self.stage, self.seen = reco, "начало", []
        self.process = wintypes.HANDLE(kernel.OpenProcess(0x0400 | 0x0010, False, reco.process.pid))
        self.file = open(reco.home / "samples.jsonl", "a", encoding="utf-8")
        threading.Thread(target=self.run, daemon=True).start()

    def sample(self, stage=None, **more):
        memory, handles, times = Memory(size=ctypes.sizeof(Memory)), wintypes.DWORD(), [wintypes.FILETIME() for _ in range(4)]
        assert psapi.GetProcessMemoryInfo(self.process, ctypes.byref(memory), memory.size), "Reco больше нет"
        kernel.GetProcessHandleCount(self.process, ctypes.byref(handles))
        kernel.GetProcessTimes(self.process, *map(ctypes.byref, times))
        cpu = sum((t.dwHighDateTime << 32 | t.dwLowDateTime) / 10_000 for t in times[2:])
        one = {"t": round(time.time(), 1), "stage": stage or self.stage, "private_mb": round(memory.private / 2**20, 2), "ram_mb": round(memory.ram / 2**20, 2),
               "handles": handles.value, "gdi": user32.GetGuiResources(self.process, 0), "user": user32.GetGuiResources(self.process, 1), "cpu_ms": round(cpu), **more}
        self.seen.append(one)
        self.file.write(json.dumps(one, ensure_ascii=False) + "\n")
        self.file.flush()
        return one

    def run(self):
        while self.reco.process.poll() is None:
            self.sample()
            time.sleep(EVERY_S)

    def grown(self, stage):
        """Насколько выросло за ступень: середина последней десятой части против середины первой, без разгона."""
        rows = [s for s in self.seen if s["stage"] == stage][2:] or [self.sample(), self.sample()]
        part = max(1, len(rows) // 10)
        middle = lambda key, some: float(np.median([s[key] for s in some]))
        first, last = rows[:part], rows[-part:]
        spent = (rows[-1]["cpu_ms"] - rows[0]["cpu_ms"]) / max(1, rows[-1]["t"] - rows[0]["t"]) / 10
        return {**{k: round(middle(k, last) - middle(k, first), 2) for k in ("private_mb", "handles", "gdi", "user")}, "now_mb": last[-1]["private_mb"], "cpu": round(spent, 2)}


class Log:
    """Журнал по мере роста: за ночь он большой, и каждый раз читать его заново нельзя."""

    def __init__(self, home):
        self.home, self.at, self.events = home, {}, []

    def read(self):
        for path in sorted((self.home / "logs").glob("*.jsonl")):
            with open(path, "rb") as f:
                f.seek(self.at.get(path, 0))
                new = f.read()
            whole = new[:new.rfind(b"\n") + 1]
            self.at[path] = self.at.get(path, 0) + len(whole)
            self.events += [e for e in map(json.loads, whole.splitlines()) if e["ev"].startswith(("call.", "recording.")) or e["lvl"] in ("warn", "error")]
        return self.events

    def wait(self, name, count, seconds=20):
        end = time.monotonic() + seconds
        while len(found := [e["d"] for e in self.read() if e["ev"] == name]) < count:
            assert time.monotonic() < end, f"нет события {name} № {count}, последние: {[(e['ev'], e['d']) for e in self.events[-4:]]}"
            time.sleep(0.1)
        return found[count - 1]


def stream(path):
    """Звук дорожки по секундам, не держа три часа в памяти."""
    ffmpeg = subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-f", "s16le", "-ar", str(RATE), "-"], stdout=subprocess.PIPE)
    while len(raw := ffmpeg.stdout.read(RATE * 2)) == RATE * 2:
        yield np.frombuffer(raw, "<i2").astype(np.float32)
    ffmpeg.wait()


def drift(folder):
    """Сдвиг микрофона относительно звонка по секундам, мс, как `offsets` в check_capture.py."""
    span, found, before = RATE // 5, [], None
    for mic, voice in zip(stream(folder / "mic.opus"), stream(folder / "call.opus")):
        if before is not None:
            # пара секунд сразу: щелчок на стыке не режется
            part, ref = np.concatenate([before[0], mic]), np.concatenate([before[1], voice])[span:-span]
            if np.abs(ref).max() > 5:
                size = 1 << (len(part) + len(ref)).bit_length()
                corr = np.fft.irfft(np.fft.rfft(part, size) * np.conj(np.fft.rfft(ref, size)), size)[:2 * span + 1]
                found.append((int(np.argmax(corr)) - span) * 1000 / RATE)
        before = (mic, voice)
    return np.array(found)


def main():
    long, shorts = app("long"), [app(f"short{n}") for n in range(TOGETHER)]
    short, wanted = shorts[0], sys.argv[1:] or ["запись", "короткие", "ожидание"]
    reco = Reco("long", [long, *shorts], min_seconds=1)  # первые программы запускаются долго и держат микрофон меньше трёх секунд
    log, watch, told = Log(reco.home), Watch(reco), []

    def say(ok, text):
        told.append(ok)
        print(f"{datetime.now():%H:%M} {'✓' if ok else '✗'} {text}", flush=True)

    def stage(name, work):
        watch.stage = name
        try:
            say(*work())
        except Exception as e:  # noqa: BLE001 — следующие ступени важнее одной сорванной
            say(False, f"{name}: {type(e).__name__}: {e}")
        assert reco.process.poll() is None, f"Reco закрылся с кодом {reco.process.returncode}"

    def record():
        seconds = round(HOURS * 3600)
        fake = call(long, seconds)
        atexit.register(fake.kill)
        folder = reco.home / "meetings" / log.wait("call.started", 1)["folder"]
        fake.wait()
        log.wait("call.ended", 1, 60)
        time.sleep(3)
        meta, grown = json.loads((folder / "meta.json").read_text("utf-8")), watch.grown("запись")
        ms = drift(folder)
        r, tenth = meta["reco"], max(1, len(ms) // 10)
        size = sum((folder / f"{t}.opus").stat().st_size for t in ("mic", "call")) / 2**20
        text = (f"запись {meta['duration_seconds'] / 3600:.2f} ч, {size:.0f} МБ, сдвиг от {ms.min():+.1f} до {ms.max():+.1f} мс, начало {np.median(ms[:tenth]):+.1f}, конец {np.median(ms[-tenth:]):+.1f}, "
                f"разрывов {r['mic']['capture']['jumps']}/{r['call']['app']['jumps']}, рост {grown}, предупреждения {r['warnings']}")
        fine = abs(meta["duration_seconds"] - seconds) <= 5 and np.abs(ms).max() <= 30 and len(ms) > seconds * 0.9
        return fine and grown["private_mb"] < 3 and grown["handles"] <= 10 and not r["warnings"], text

    def many():
        rest, before = random.Random(1), len([e for e in log.read() if e["ev"] == "call.ended"])
        rounds, idle = CALLS // TOGETHER, []
        for n in range(1, rounds + 1):
            for fake in [call(a, 3) for a in shorts]:
                fake.wait()
            log.wait("call.ended", before + n * TOGETHER, 30)
            if n % max(1, rounds // 20) == 0:
                # посреди созвона память и открытые объекты другие, сравнивать можно только покой
                time.sleep(2)
                idle.append((n * TOGETHER, watch.sample("покой", heap_kb=round(heap_kb(reco.process.pid)))))
            time.sleep(rest.choice((0, 0.3, 1.5)))
        saved = [d for d in (reco.home / "meetings").iterdir() if (d / "meta.json").exists()]
        lengths = [json.loads((d / "meta.json").read_text("utf-8"))["duration_seconds"] for d in saved]
        idle = idle[len(idle) // 4:]  # первые созвоны разгоняют программу
        kb, handles = (np.polyfit([n for n, _ in idle], [s[key] for _, s in idle], 1)[0] for key in ("heap_kb", "handles"))
        handles, gdi = handles * 100, idle[-1][1]["gdi"] - idle[0][1]["gdi"]
        return len(saved) == rounds * TOGETHER + before and kb < 2 and handles < 3 and gdi <= 5, (
            f"коротких созвонов {rounds * TOGETHER}, встреч {len(saved)}, короче всего {min(lengths)} с, в покое на созвон {kb:+.2f} КБ, "
            f"на сотню {handles:+.1f} открытых объектов, занято {idle[0][1]['heap_kb']} → {idle[-1][1]['heap_kb']} КБ, выделено {idle[-1][1]['private_mb']} МБ")

    def night():
        hour, minute = map(int, UNTIL.split(":"))
        end = datetime.now().replace(hour=hour, minute=minute, second=0)
        end += timedelta(days=end < datetime.now())
        begun, calls = datetime.now(), len([e for e in log.read() if e["ev"] == "call.started"])
        while datetime.now() < end and reco.process.poll() is None:
            time.sleep(5)
        grown, extra = watch.grown("ожидание"), len([e for e in log.read() if e["ev"] == "call.started"]) - calls
        fake = call(short, 6)
        dialled = time.monotonic()
        log.wait("call.started", calls + extra + 1, 15)
        caught = time.monotonic() - dialled
        fake.wait()
        log.wait("call.ended", calls + extra + 1, 30)
        return grown["private_mb"] < 2 and grown["handles"] <= 5 and grown["cpu"] < 0.5 and not extra, (
            f"ожидание {(end - begun).total_seconds() / 3600:.1f} ч, рост {grown}, лишних записей {extra}, утренний созвон пойман за {caught:.1f} с")

    for name, work in (("запись", record), ("короткие", many), ("ожидание", night)):
        if name in wanted:
            stage(name, work)
    faults = [(e["t"], e["ev"], e["d"]) for e in log.read() if e["lvl"] == "error"]
    say(not faults, f"ошибок в журнале {len(faults)}: {faults[:3]}")
    reco.quit()
    homes, broken = rules.check(WORK)
    say(not broken, f"общие правила: нарушений {len(broken)} {broken[:5]}")
    print(f"Файлы: {WORK}")
    raise SystemExit(0 if all(told) else 1)


if __name__ == "__main__":
    pathlib.Path(WORK).mkdir(parents=True, exist_ok=True)
    main()
