"""Проверка живого текста на поддельном созвоне, около минуты.

    python tools/build.py && python tools/check_speech.py [СЦЕНАРИЙ…]

Разговор вымышленный, его читают голоса Windows, играет он почти неслышно. Вместо микрофона пишется тот же вывод,
поэтому «мои» слова — целиком эхо, и показывать их Reco не должен. Модели берутся из `Reco/models` или RECO_MODELS.
"""
import ctypes
import difflib
import json
import re
import subprocess
import time
from ctypes import wintypes
from datetime import datetime, timedelta

import numpy as np

import analyze
import check_processing as talk
from check_capture import RATE, WORK, app, call, only, pcm, run
from check_tray import Reco, ask, looks, tap, user32, windows

QUIET = 10 ** (-30 / 20)
WANT = talk.plain(" ".join(text for who, text in talk.TALK if who != "я"))


def speech(pause=1.0):
    """Реплики собеседников без моих, 48 кГц для fake-call. Возвращает файл и длину в секундах."""
    path = WORK / "speech.raw"
    parts = []
    for i, (who, _) in enumerate(talk.TALK):
        if who != "я":
            parts += [talk.sound(talk.VOICE / f"{i}.wav", "-af", "loudnorm=I=-22:TP=-3"), np.zeros(int(RATE * pause), "f4")]
    x = np.concatenate(parts) * QUIET
    raw = subprocess.run(["ffmpeg", "-v", "error", "-f", "f32le", "-ar", str(RATE), "-ac", "1", "-i", "-", "-f", "s16le", "-ar", "48000", "-"],
                         input=x.astype("<f4").tobytes(), capture_output=True, check=True).stdout
    if not path.exists():
        path.write_bytes(raw)
    return path, len(x) // RATE + 1


def prepare(name, exe, models=True, env=None, **settings):
    reco = Reco(name, [exe], start=False, live=True, **settings)
    reco.env = env or {}
    if models:
        talk.models(reco.home)
    reco.start()
    return reco


def said(reco, id_=None, start=0, **more):
    id_ = id_ or ask(reco, "state")["calls"][0]["id"]
    return ask(reco, "live", id=id_, **{"from": start}, **more)


def until(what, test, seconds=12):
    end = time.monotonic() + seconds
    while not (got := test()):
        assert time.monotonic() < end, f"не дождался: {what}"
        time.sleep(.1)
    return got


def words(answer, me=False):
    return talk.plain(" ".join(p["text"] for p in answer["phrases"] if p["me"] is me))


def bubbles(reco):
    return next(iter(windows(reco.process.pid, "RecoBubbles")), None)


def switch(reco, on):
    """Нажимает кнопку живого текста на виджете: она вторая справа."""
    tap(reco, 48)
    until("кнопка сработала", lambda: ask(reco, "settings")["live"] is on)


def workers(reco):
    find = f"(Get-CimInstance Win32_Process -Filter \"Name='reco-worker.exe' and ParentProcessId={reco.process.pid}\").ProcessId"
    out = subprocess.run(["powershell", "-NoProfile", "-Command", find], capture_output=True, text=True, check=True).stdout
    return [int(n) for n in out.split()]


def no_words(reco):
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl")).lower()
    assert "понедельник" not in log and "исправлен" not in log, "слова разговора попали в журнал"


def whole():
    """Слова доходят до ленты и облачков, эха нет, пауза и выключатель действуют сразу, запись цела."""
    exe = app("speech")
    reco = prepare("speech", exe)
    path, length = speech()
    begun = int(time.time() * 1000) + 2_500
    fake = call(exe, length + 16, "--voice", path, "--voice-at", begun)
    reco.wait("live.loaded")
    looks(reco, "rec")
    hwnd, kind, box = until("облачка", lambda: bubbles(reco)), wintypes.DWORD(), wintypes.RECT()
    assert user32.GetWindowDisplayAffinity(wintypes.HWND(hwnd), ctypes.byref(kind)) and kind.value == 0x11, "облачка видны при показе экрана"
    style = user32.GetWindowLongW(wintypes.HWND(hwnd), -20)
    assert style & 0x20 and style & 0x08000000 and user32.GetForegroundWindow() != hwnd, f"облачка мешают мыши: {style:#x}"
    # первая буква уже окно, но слова в нём ещё нет
    until("слова в облачке", lambda: user32.GetWindowRect(wintypes.HWND(hwnd), ctypes.byref(box)) and box.right - box.left > 60 and box.bottom - box.top > 20)
    time.sleep(max(0, begun / 1000 + length + 1 - time.time()))
    answer = said(reco)
    close = difflib.SequenceMatcher(None, WANT, words(answer)).ratio()
    assert answer["stage"] == "on" and close > .85, f"совпало {close:.2f}: {answer}"
    mine = words(answer, me=True)
    assert len(mine) <= 3, f"эхо показано моими словами: {mine}"
    assert all(a["s"] <= b["s"] + 2 for a, b in zip(answer["phrases"], answer["phrases"][1:])), answer
    assert len(said(reco, last=1)["phrases"]) == 1 and len(said(reco, start=answer["phrases"][-1]["id"])["phrases"]) == 1
    # выключатели: облачка отдельно, весь живой текст отдельно
    ask(reco, "set", values={"bubbles": False})
    until("облачка выключены", lambda: not bubbles(reco))
    assert len(workers(reco)) == 1
    ask(reco, "set", values={"bubbles": True})
    switch(reco, False)
    reco.wait("live.stopped")
    until("рабочая программа закрылась", lambda: not workers(reco))
    assert said(reco)["stage"] == "off" and not bubbles(reco)
    switch(reco, True)
    reco.wait("live.started", count=2)
    until("текст включён снова", lambda: said(reco)["stage"] == "on")
    assert len(workers(reco)) == 1
    switch(reco, False)
    until("рабочая программа закрылась снова", lambda: not workers(reco))
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    folder, meta = only(reco.home / "meetings")
    track = np.abs(pcm(folder / "call.opus"))
    assert track.max() > 200 and not meta["reco"]["warnings"], meta["reco"]["warnings"]
    end, spent = reco.events("live.stopped")[0]["d"], reco.events("live.summary")[0]["d"]
    assert end["why"] == "off" and end["restarts"] == end["lost_ms"] == 0 and end["words"] >= len(WANT) * .85, end
    drawn = max((e["d"] for e in reco.events("bubbles.shown")), key=lambda d: d["phrases"])
    assert drawn["phrases"] >= 3 and drawn["frame_ms"] < 8, drawn
    no_words(reco)
    return (f"слов совпало {close * 100:.0f} %, моих {len(mine)}, счёт {spent['cpu_ms'] / spent['sound_s'] / 10:.0f} % ядра, {spent['peak_mb']:.0f} МБ, "
            f"кадр облачков {drawn['frame_ms']} мс, худший {drawn['worst_ms']} мс")


def broken():
    """Рабочую программу убили: через пару секунд новая, запись не заметила. На паузе облачков нет."""
    exe = app("speech-kill")
    reco = prepare("speech-kill", exe)
    path, length = speech()
    fake = call(exe, length + 6, "--voice", path, "--voice-at", int(time.time() * 1000) + 2_500)
    reco.wait("live.loaded")
    until("первые слова", lambda: len(words(said(reco))) >= 3)
    before = said(reco)["phrases"]
    pid, = workers(reco)
    subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True, check=True)
    assert reco.wait("live.failed")["wait_s"] == 2
    until("живой текст прервался", lambda: said(reco)["stage"] == "again", 3)
    reco.wait("live.loaded", count=2)
    fresh = until("слова после сбоя", lambda: [p for p in said(reco)["phrases"] if p["id"] > before[-1]["id"]])
    assert fresh and said(reco)["phrases"][0]["text"] == before[0]["text"], "сказанное до сбоя потерялось"
    until("облачка", lambda: bubbles(reco))
    reco.send("Пауза")
    until("на паузе облачков нет", lambda: not bubbles(reco))
    time.sleep(1)
    count = len(words(said(reco)))
    time.sleep(1.5)
    assert len(words(said(reco))) == count, "слова идут и на паузе"
    reco.send("Продолжить")
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    _, meta = only(reco.home / "meetings")
    holes = [e for e in meta["reco"]["events"] if e["event"] not in ("paused", "resumed", "stopped")]
    end = reco.wait("live.stopped")
    assert end["why"] == "call-ended" and end["restarts"] == 1, end
    no_words(reco)
    return f"новая программа считает, прежние слова на месте, пауза молчит, событий в записи {len(holes)}"


def next_one():
    """Следующая встреча сразу: лента начинается заново, счёт не прерывается."""
    exe = app("speech-next")
    reco = prepare("speech-next", exe, tail_seconds=8)
    path, length = speech(pause=.4)
    begun = int(time.time() * 1000) + 2_500
    fake = call(exe, length + 9, "--voice", path, "--voice-at", begun, "--window", 1, 0, 99, "Программа", "--window", 2, 0, 9, "Встреча · Планёрка",
                "--mic-off", 9, 11, "--window", 3, 11, 99, "Встреча · Ретро")
    reco.wait("live.loaded")
    until("первые слова", lambda: len(words(said(reco))) >= 3)
    folder = ask(reco, "state")["calls"][0]["folder"]
    line = ask(reco, "state")["calls"][0]
    first = said(reco)["phrases"][0]["id"]
    reco.wait("call.seam", 25)
    until("новая папка", lambda: ask(reco, "state")["calls"][0]["folder"] != folder)
    until("лента новой встречи", lambda: all(p["id"] > first for p in said(reco)["phrases"]))
    assert line["id"] == ask(reco, "state")["calls"][0]["id"] and len(reco.events("live.started")) == 1
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    no_words(reco)
    return "лента второй встречи без слов первой, модель не перезагружалась"


def nothing():
    """Модели нет: запись идёт, окно знает, что скачать. Живой текст выключен: рабочей программы нет."""
    exe = app("speech-none")
    script = WORK / "панель.json"
    script.write_text(json.dumps([{"until": "Скачать"}]), "utf-8")
    reco = prepare("speech-none", exe, models=False, env={"RECO_UI_SCRIPT": str(script)})
    fake = call(exe, 16)
    assert reco.wait("live.blocked")["why"] == "no-models"
    lacks = ask(reco, "state")["live_lacks"]
    assert lacks["mb"] > 100 and "gigaam-v4" in lacks["ids"] and said(reco)["stage"] == "no-models", lacks
    looks(reco, "start")
    switch(reco, False)
    assert not workers(reco) and not bubbles(reco)
    # показать нечего: кнопка открывает панель, где модель можно скачать. Окно держит за краем экрана его сценарий
    switch(reco, True)
    reco.wait("widget.opened")
    reco.wait("window.closed", 15)
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    assert not reco.events("live.started") and len(reco.saved()) == 1
    return f"запись цела, кнопка виджета открыла панель, скачать {lacks['mb']} МБ"


def journal():
    """Разбор журнала называет сбой и не ругается на остальное."""
    since = datetime.now().astimezone() - timedelta(minutes=10)
    for name, text in {"speech": None, "speech-kill": "живой текст прервался", "speech-none": "живого текста не было"}.items():
        found = [f"{kind} {what}" for kind, _, what, _ in analyze.analyze(WORK / name, since, tests=True)[2]]
        found = [f for f in found if "% ядра, цель до" not in f and "Windows промолчала" not in f]
        assert any((text or "") in f.lower() for f in found) if text else not found, f"{name}: {found}"
    return "сбой и нехватка модели названы"


if __name__ == "__main__":
    talk.tracks()  # голоса Windows читают разговор один раз
    run({"созвон": whole, "сбой и пауза": broken}, {"следующая встреча": next_one, "нет модели": nothing}, {"разбор журнала": journal}, common=True)
