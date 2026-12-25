"""Нарочные поломки: испорченная папка, сон посреди созвона, медленный диск при двух созвонах. Около минуты.

    cargo build --release && python tools/check_audit.py [СЦЕНАРИЙ ...]

Устройства и число одновременных сценариев выбираются теми же
переменными, что в check_capture.py. Звук микрофона в файлы не пишется.
"""
import ctypes
import json
import time
from ctypes import wintypes
from datetime import datetime

import numpy as np

from check_capture import WORK, app, call, free_output, main_output, meetings, run, watch
from check_tray import Reco
from rules import events, moment

kernel32, ntdll, psapi = ctypes.WinDLL("kernel32"), ctypes.WinDLL("ntdll"), ctypes.WinDLL("psapi")


class Memory(ctypes.Structure):
    _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD)] + [
        (name, ctypes.c_size_t) for name in ("peak_ram", "ram", "peak_paged", "paged", "peak_nonpaged", "nonpaged", "private", "peak_private")]


def memory(process):
    """Сколько памяти выделено сейчас и в худший миг, МБ."""
    m = Memory(ctypes.sizeof(Memory))
    assert psapi.GetProcessMemoryInfo(wintypes.HANDLE(int(process._handle)), ctypes.byref(m), m.cb)
    return m.private / 1e6, m.peak_private / 1e6


def freeze(process, seconds):
    """Процесс не работает совсем, а часы идут: для него это то же, что сон компьютера."""
    handle = wintypes.HANDLE(int(process._handle))
    assert ntdll.NtSuspendProcess(handle) == 0
    try:
        time.sleep(seconds)
    finally:
        ntdll.NtResumeProcess(handle)


def spoiled():
    """Оборванную запись восстановить нельзя, а новые созвоны пишутся. Журнал обычный, отметка «жив» в нём есть."""
    exe = app("spoiled")
    reco = Reco("spoiled", [exe], start=False)
    reco.save({**reco.settings(), "log": "info"})
    old = reco.home / "meetings" / "2026.12.20-1000"
    (old / "meta.json.tmp").mkdir(parents=True)  # папка на месте временного файла: итог не записать
    (old / ".recording.json").write_text(json.dumps({"started": "2026-12-20T10:00:00.000+04:00"}), "utf-8")
    reco.start()
    call(exe, 7).wait()
    reco.wait("call.ended", 15)
    alive, told = reco.events("app.alive"), [e["d"]["title"] for e in reco.events("tray.notice")]
    reco.quit()
    assert len(reco.saved()) == 1, [e["ev"] for e in reco.events()]
    assert alive, "в обычном журнале нет отметки «жив»"
    assert told.count("Запись не закрыта") == 1 and (old / ".recording.json").exists(), told
    return "новая встреча записана, о старой сказано один раз"


def moves(meta):
    return [e["at_ms"] for e in meta["reco"]["events"] if e["event"] == "output-switched"]


def spoken(name, seconds):
    """Голос первые секунды, дальше тишина: запись знает, на каком устройстве говорят."""
    path = WORK / f"{name}.pcm"
    path.write_bytes(np.random.default_rng(1).integers(-1500, 1500, 48_000 * seconds).astype("<i2").tobytes())
    return path


def dozed():
    """Процесс замер посреди созвона на 20 секунд, как при коротком сне: запись одна и остаётся на своём устройстве."""
    exe, free = app("dozed"), free_output()
    reco = Reco("dozed", [exe])
    # на втором устройстве каждые 4 секунды сигнал в 0,4 с, один из них звучит сразу после пробуждения
    beeps = ["--beep-to", free, "--beep-at", 7] if free else []
    began = time.monotonic()
    fake = call(exe, 40, "--voice", spoken("dozed", 5), *beeps)
    reco.wait("call.started")
    time.sleep(max(0, began + 11 - time.monotonic()))
    before, _ = memory(reco.process)
    freeze(reco.process, began + 31.15 - time.monotonic())
    time.sleep(6)
    _, peak = memory(reco.process)
    fake.wait()
    reco.wait("call.ended", 20)
    reco.quit()
    found = [meta for _, meta in reco.saved()]
    seconds = [m["duration_seconds"] for m in found]
    text = f"записи {seconds} с, память выросла на {peak - before:.1f} МБ, переходы {[moves(m) for m in found]}"
    assert len(found) == 1 and abs(seconds[0] - 40) <= 3 and not [m for m in moves(found[0]) if m < 39_000], text
    return text


def slept():
    """Долгий сон посреди созвона: встреча кончается на нём, после пробуждения начинается новая. Память не растёт."""
    exe = app("slept")
    reco = Reco("slept", [exe], "--asleep", 15)
    fake = call(exe, 48)
    reco.wait("call.started")
    time.sleep(8)
    before, _ = memory(reco.process)
    freeze(reco.process, 25)
    time.sleep(3)
    _, peak = memory(reco.process)
    fake.wait()
    reco.wait("call.ended", 20, count=2)
    reco.quit()
    found = [meta for _, meta in reco.saved()]
    tracks = [m["reco"]["call"]["file"]["duration_ms"] - m["reco"]["mic"]["file"]["duration_ms"] for m in found]
    text = (f"записи {[(m['duration_seconds'], m['stop_reason']) for m in found]}, дорожки расходятся на {tracks} мс, "
            f"память выросла на {peak - before:.1f} МБ")
    assert len(found) == 2 and found[0]["stop_reason"] == "computer-slept", text
    assert 6 <= found[0]["duration_seconds"] <= 11 and 11 <= found[1]["duration_seconds"] <= 17 and peak - before < 6, text
    assert max(map(abs, tracks)) <= 30, text
    return text


def crowded():
    """Диск первого созвона завис на 8 секунд, когда тот закрывался. Второй этого не ждёт.
    """
    first, second = app("crowded-a"), app("crowded-b")
    out, probe = watch("crowded", [first, second], 34, "--tail", 1, "--min", 1, "--stall", 8000)
    call(first, 9)  # диск зависает на шестой секунде записи на восемь секунд, созвон кончается на девятой
    time.sleep(11)
    began = time.time()
    call(second, 14).wait()
    probe.wait(40)
    found = {meta["process_family"]: meta for _, meta in meetings(out)}
    assert set(found) == {first.name, second.name}, list(found)
    assert found[first.name]["reco"]["slowest_ms"]["disk"] >= 7000, found[first.name]["reco"]["slowest_ms"]
    late = datetime.fromisoformat(found[second.name]["started"]).timestamp() - began
    freed = next(moment(e) for e in events(out) if e["ev"] == "recorder.slow" and e["d"]["what"] == "disk") - began
    assert freed > 2 and late <= 1.5, f"диск ожил через {freed:.1f} с, второй созвон начал писаться через {late:.1f} с"
    assert found[second.name]["reco"]["heard_seconds"]["call"] >= 14 - late - 2, found[second.name]["reco"]
    return f"второй созвон начал писаться через {late:.1f} с, а первый закрылся только через {freed:.1f} с"


def listening():
    """Вышли из созвона, а программа дальше слушает колонки, где играет музыка: встреча всё равно кончается."""
    exe = app("listening")
    reco = Reco("listening", [exe], "--listens", 8, tail_seconds=3)
    music = call(app("listening-music"), 30, "--no-mic")
    fake = call(exe, 30, "--listens", main_output(), "--listens-at", 1, "--leave", 9, "--keep-listening")
    reco.wait("call.started")
    end = reco.wait("call.ended", 24)
    assert reco.events("call.listens"), "запись кончилась, но не из-за этого правила"
    assert end["reason"] == "call-ended" and 7_000 <= end["duration_ms"] <= 11_000, end
    fake.wait()
    music.wait()
    reco.quit()
    return f"записано {end['duration_ms'] / 1000:.1f} с, музыка после созвона запись не держит"


if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    run({"испорченная папка": spoiled, "короткий сон": dozed, "долгий сон": slept, "диск завис при двух созвонах": crowded,
         "слушает после созвона": listening}, common=True)
