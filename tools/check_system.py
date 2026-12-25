"""Поломки вокруг Reco: диск не принимает запись, папка встреч пропала или закрыта, файлы держит антивирус, процессы гибнут.

    python tools/build.py build --release && python tools/check_system.py [СЦЕНАРИЙ ...]

Права администратора не нужны, система не меняется: всё происходит внутри папки прогона. Устройства, модели и число
одновременных сценариев задают те же переменные, что в check_capture.py и check_processing.py.
"""
import ctypes
import json
import os
import pathlib
import random
import subprocess
import threading
import time
from ctypes import wintypes
from functools import partial

import numpy as np

import check_processing as processing
from check_capture import WORK, app, call, meetings, run
from check_tray import Reco, ask

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.CreateFileW.restype = wintypes.HANDLE
kernel32.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
kernel32.LockFile.argtypes = [wintypes.HANDLE] + [wintypes.DWORD] * 4
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
NONE = wintypes.HANDLE(-1).value
READ, SHARE_RW, SHARE_ALL = 0x80000000, 3, 7


def touch(path, share):
    """Открывает файл на чтение, как это делают антивирус и поиск Windows. `None` — не вышло."""
    handle = kernel32.CreateFileW(str(path), READ, share, None, 3, 0, None)
    return None if handle == NONE else handle


class Around(threading.Thread):
    """Следит за папкой и вмешивается в каждый новый файл, пока открыт блок `with`."""

    def __init__(self, *roots):
        super().__init__(daemon=True)
        self.roots, self.over, self.count = roots, threading.Event(), 0

    def __enter__(self):
        self.start()
        return self

    def __exit__(self, *_):
        self.over.set()
        self.join()

    def files(self):
        for root in self.roots:
            try:
                for path in root.iterdir():
                    yield path
                    if path.is_dir() and path.name[:1].isdigit():
                        yield from path.iterdir()
            except OSError:
                pass  # папку переименовали или убрали


class Full(Around):
    """Диск заполнен. Дорожки не растут, `meta.json` не записать, а крошечные файлы и папки ещё создаются:
    на NTFS так и бывает, они помещаются в таблицу файлов."""

    def run(self):
        held, dams = {}, set()
        while not self.over.is_set():
            for path in self.files():
                if path.suffix == ".opus" and path not in held and (handle := touch(path, SHARE_ALL)):
                    size = path.stat().st_size
                    if kernel32.LockFile(handle, size & 0xFFFFFFFF, size >> 32, 0xFFFFFFFF, 0x7FFFFFFF):
                        held[path], self.count = handle, self.count + 1
                    else:
                        kernel32.CloseHandle(handle)
                elif path.is_dir() and path.name[:1].isdigit() and not (dam := path / "meta.json.tmp").exists():
                    try:
                        dam.mkdir()
                        dams.add(dam)
                    except OSError:
                        pass
            time.sleep(0.002)
        for handle in held.values():
            kernel32.CloseHandle(handle)
        end = time.monotonic() + 5
        while (dams := {d for d in dams if d.is_dir()}) and time.monotonic() < end:
            for dam in dams:
                try:
                    dam.rmdir()
                except OSError:
                    time.sleep(0.01)  # папку в этот миг смотрит сам Reco
        assert not dams, f"помеха осталась: {dams}"


class Nosy(Around):
    """Антивирус: открывает каждый новый или изменённый файл на `hold` секунд и не даёт его заменить или удалить."""

    def __init__(self, *roots, hold):
        super().__init__(*roots)
        self.hold = hold

    def run(self):
        seen, held = {}, []
        while not self.over.is_set():
            for path in self.files():
                try:
                    stamp = path.stat().st_mtime_ns
                except OSError:
                    continue
                if path.is_file() and path.suffix not in (".opus", ".jsonl") and seen.get(path) != stamp and (handle := touch(path, SHARE_RW)):
                    seen[path] = stamp
                    held.append((time.monotonic() + self.hold, handle))
                    self.count += 1
            while held and held[0][0] <= time.monotonic():
                kernel32.CloseHandle(held.pop(0)[1])
            time.sleep(0.001)
        for _, handle in held:
            kernel32.CloseHandle(handle)


def deny(path, rights, on=True):
    """Запрещает себе эти права на папку проверки или снимает запрет."""
    who = f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}"
    change = ["/deny", f"{who}:{rights}"] if on else ["/remove:d", who]
    subprocess.run(["icacls", str(path), *change], capture_output=True, check=True)


def told(reco):
    return [(e["d"]["title"], e["d"]["text"]) for e in reco.events("tray.notice")]


def spoils(root):
    """Папки без `meta.json` и чужие остатки: их не должно быть, пока Reco ещё работает."""
    return [f"{d.name}: {sorted(p.name for p in d.iterdir())}" for d in sorted(root.iterdir())
            if d.is_dir() and d.name[:1].isdigit() and (not (d / "meta.json").is_file() or (d / ".recording.json").exists())]


def settle(root, seconds=20):
    """Ждёт, пока Reco сам приведёт папку встреч в порядок."""
    end = time.monotonic() + seconds
    while (left := spoils(root)) and time.monotonic() < end:
        time.sleep(0.2)
    assert not left, f"сам не прибрал за {seconds} с: {left}"


def full_disk():
    """Диск заполнился на восьмой секунде и освободился через двадцать пять: записанное цело, запись продолжилась сама."""
    exe = app("disk")
    reco = Reco("disk", [exe])
    root = reco.home / "meetings"
    fake = call(exe, 70)
    reco.wait("call.started")
    time.sleep(8)
    with Full(root) as disk:
        time.sleep(25)
        tries = len(reco.events("call.started"))
        piles = [d.name for d in root.iterdir() if d.is_dir()]
    fake.wait()
    reco.wait("call.ended")
    time.sleep(3)
    settle(root)
    notices = told(reco)
    reco.quit()
    found = [(m["duration_seconds"], m["stop_reason"]) for _, m in reco.saved()]
    text = f"пока места не было: попыток {tries - 1}, папок {len(piles)}, дорожек задето {disk.count}; записи {found}, сказано {notices}"
    assert disk.count and found[0][0] >= 5 and found[-1][0] >= 15, text
    assert len(found) == 2, text
    assert sum("прервалась" in t for t, _ in notices) == 1, text
    return text


def lost_folder():
    """Диск со встречами пропал посреди созвона и вернулся: эта встреча спасена, следующая пишется, всё без перезапуска."""
    exe, home = app("lost"), WORK / "lost"
    real, place = WORK / "lost-disk", WORK / "lost-place"
    (real / "meetings").mkdir(parents=True)
    place.mkdir()
    link = place / "disk"
    join = lambda: subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(real)], capture_output=True, check=True)
    join()
    reco = Reco("lost", [exe], meetings=str(link / "meetings"))
    first = call(exe, 12)
    reco.wait("call.started")
    time.sleep(5)
    link.rmdir()
    deny(place, "(AD,WD)")
    try:
        first.wait()
        time.sleep(4)
        second = call(exe, 34)
        time.sleep(8)
        during = told(reco)
    finally:
        deny(place, "", on=False)
        join()
    second.wait()
    reco.wait("call.ended", 15)
    time.sleep(3)
    settle(real / "meetings")
    reco.quit()
    found = [(m["duration_seconds"], m["stop_reason"]) for _, m in meetings(real / "meetings")]
    text = f"записи {found}, сказано {during}"
    assert not (place / "disk").is_dir() or (place / "disk").resolve() == real.resolve(), "Reco создал свою папку на месте пропавшей"
    assert len(found) == 2 and found[0][0] >= 10 and found[1][0] >= 10, text
    assert during, f"человеку ничего не сказано: {text}"
    return text


def no_folder():
    """Диска со встречами нет уже при запуске: сказано один раз, выход не ждёт, а диск появился — созвон записан."""
    exe, place = app("absent"), WORK / "absent-place"
    place.mkdir()
    deny(place, "(AD,WD)")
    reco = Reco("absent", [exe], start=False, meetings=str(place / "disk" / "meetings"))
    try:
        reco.start()
        time.sleep(17)  # попытки на 5-й и 15-й секунде, следующая через 20
        during, state = told(reco), ask(reco, "state")
        began = time.monotonic()
        reco.quit()
        took = time.monotonic() - began
        reco.start()
        fake = call(exe, 26)
        time.sleep(7)
    finally:
        deny(place, "", on=False)
    fake.wait()
    reco.wait("call.ended", 15)
    reco.quit()
    found = [(m["duration_seconds"], m["stop_reason"]) for _, m in meetings(place / "disk" / "meetings")]
    text = f"записи {found}, сказано {during}, причина «{state['problem']}», выход за {took:.1f} с"
    assert len(during) == 1 and state["problem"] and took < 3, text
    assert len(found) == 1 and found[0][0] >= 8, text
    assert not reco.events("app.quit_timeout"), text
    return text


def closed_folder():
    """В папку встреч нельзя писать: причина названа, папок не плодит, а когда разрешили, запись началась сама."""
    exe = app("closed")
    reco = Reco("closed", [exe], start=False)
    root = reco.home / "meetings"
    root.mkdir()
    deny(root, "(AD,WD)")
    try:
        reco.start()
        fake = call(exe, 40)
        time.sleep(12)
        during, piles = told(reco), list(root.iterdir())
        state = ask(reco, "state")
    finally:
        deny(root, "", on=False)
    fake.wait()
    reco.wait("call.ended", 15)
    reco.quit()
    found = [(m["duration_seconds"], m["stop_reason"]) for _, m in reco.saved()]
    text = f"записи {found}, сказано {during}, папок было {len(piles)}, причина «{state['problem']}»"
    assert len(found) == 1 and found[0][0] >= 12 and not piles and len(during) == 1 and state["problem"], text
    return text


TALKING = threading.Lock()


def voice():
    """Голос собеседников для подставного созвона: 48 кГц, 16 бит."""
    path = WORK / "voice.pcm"
    with TALKING:
        if not path.exists():
            processing.SOUND = processing.tracks()
            path.write_bytes((np.repeat(processing.SOUND[1], 3) * 32_000).clip(-32_000, 32_000).astype("<i2").tobytes())
    return path


def antivirus():
    """Каждый новый файл полсекунды держит антивирус: встреча записана, расшифрована и названа, ошибок нет."""
    exe, speech = app("nosy"), voice()
    reco = processing.prepare("nosy", apps=[exe])
    home, root = reco.home, reco.home / "meetings"
    with Nosy(root, home, hold=0.5) as virus:
        reco.start()
        fake = call(exe, 9, "--voice", speech)
        reco.wait("call.started")
        time.sleep(3)
        now = ask(reco, "state")["calls"][0]
        ask(reco, "choose", id=now["folder"], title="Своё имя")
        for days in (20, 30, 40, 50):  # каждая следующая запись застаёт файл прошлой в руках антивируса
            ask(reco, "set", values={"keep_audio_days": days})
            time.sleep(0.15)
        fake.wait()
        reco.wait("call.ended")
        reco.wait("process.done", 25)
        time.sleep(2)
    errors = [(e["ev"], e["d"].get("text")) for e in reco.events() if e["lvl"] == "error"]
    settle(root, 1)
    reco.quit()
    found = [(m["duration_seconds"], m["stop_reason"], m["title"], (d / "transcript.json").exists()) for d, m in meetings(root)]
    text = f"файлов задержано {virus.count}, встречи {found}, ошибки {errors}"
    assert virus.count >= 5 and not errors and all(done for *_, done in found) and any(t == "Своё имя" for _, _, t, _ in found), text
    return text


def far_path():
    """Папка встреч с эмодзи и путём длиннее 260 знаков: встреча записана, расшифрована, хук получил верный путь."""
    exe, speech = app("far"), voice()
    root = WORK / "far-disk" / "🎧 Встречи & «планёрки» 100%"
    while len(str(root)) < 280:
        root /= "очень длинное имя папки, какие бывают в OneDrive"
    reco = processing.prepare("far", apps=[exe], meetings=str(root))
    reco.save({**reco.settings(), "hooks": processing.hooks(reco, "transcript.ready")})
    reco.start()
    call(exe, 9, "--voice", speech).wait()
    reco.wait("process.done", 40)
    reco.wait("hook.done", 20)
    said = processing.heard(reco)
    reco.quit()
    long = pathlib.Path("\\\\?\\" + str(root))  # сам Python длинных путей без этой приставки не видит
    found = [(m["duration_seconds"], (d / "transcript.json").exists()) for d, m in meetings(long)]
    errors = [(e["ev"], e["d"].get("text")) for e in reco.events() if e["lvl"] == "error"]
    text = f"путь {len(str(root))} знаков, встречи {found}, хук {[h['session'][-40:] for h in said]}, ошибки {errors}"
    assert len(found) == 1 and found[0][1] and not errors, text
    assert len(said) == 1 and said[0]["session"] == str(root / next(long.iterdir()).name), text
    return text


SEED = int(os.environ.get("RECO_SEED") or 1)
FIND = "Get-CimInstance Win32_Process -Filter \"Name='reco-worker.exe'\" | ForEach-Object { \"$($_.ProcessId) $($_.ParentProcessId)\" }"


def workers():
    """Помощники Reco: `{номер: чей}`."""
    out = subprocess.run(["powershell.exe", "-NoProfile", "-Command", FIND], capture_output=True, text=True).stdout
    return {int(a): int(b) for a, b in (line.split() for line in out.splitlines() if line.strip())}


def killed(n):
    """Reco или его помощник убит в случайный миг: на созвоне, при закрытии записи, во время расшифровки."""
    rng, exe, speech = random.Random(SEED * 1000 + n), app(f"dead{n}"), voice()
    reco = processing.prepare(f"dead{n}", apps=[exe], know=False)
    root, length = reco.home / "meetings", 14
    began = time.monotonic()
    reco.start()
    fake = call(exe, length, "--voice", speech)
    helper = rng.random() < 0.35
    if helper:
        what = "помощник"
        reco.wait("worker.started", 40)
        time.sleep(rng.uniform(0, 3))
        mine = [pid for pid, parent in workers().items() if parent == reco.process.pid]
        for pid in mine:
            subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)
        at = time.monotonic() - began
        if mine:
            time.sleep(1)
            reco.send("Повторить обработку", expect=0) if reco.events("process.failed") else None
    else:
        what = "Reco"
        # половина ударов — в конец созвона и закрытие записи, там больше всего работы с файлами
        time.sleep(rng.uniform(length, length + 5) if rng.random() < 0.5 else rng.uniform(0.5, length + 12))
        reco.process.kill()
        reco.process.wait()
        at = time.monotonic() - began
        time.sleep(0.3)
        reco.start()
    fake.wait()
    text = f"{what} убит на {at:.1f} с"
    end = time.monotonic() + 90
    ready = lambda: (all_ := [d for d in root.iterdir() if d.is_dir()]) and all((d / "transcript.json").exists() for d in all_) and not spoils(root)
    while not ready() and time.monotonic() < end:
        time.sleep(0.3)
    inside = {d.name: sorted(p.name for p in d.iterdir()) for d in root.iterdir()}
    assert ready(), f"{text}: через 90 с не всё готово: {inside}"
    found = [m["duration_seconds"] for _, m in meetings(root)]
    time.sleep(1)
    reco.quit()
    assert sum(found) >= length - 8, f"{text}: записано {found} из {length} с"
    left = [str(p.relative_to(reco.home)) for p in reco.home.rglob("*") if p.suffix in (".tmp", ".part") or p.name.startswith(".recording")]
    json.loads((reco.home / "settings.json").read_text("utf-8"))
    assert not left, f"{text}: остались {left}"
    time.sleep(0.5)
    lost = [pid for pid, parent in workers().items() if parent == reco.process.pid]
    assert not lost, f"{text}: остались помощники {lost}"
    return f"{text}, записано {found}"


if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    run({"диск заполнился": full_disk, "папка пропала": lost_folder, "папка закрыта": closed_folder, "папки нет": no_folder, "антивирус": antivirus, "длинный путь": far_path},
        {f"гибель {n}": partial(killed, n) for n in range(int(os.environ.get("RECO_KILLS") or 12))}, common=True)
