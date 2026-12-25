"""Проверка программы в трее с поддельными созвонами, около минуты.

    cargo build --release && python tools/check_tray.py

Пункты меню нажимает второй запуск `reco.exe --send ТЕКСТ`: он ищет пункт в том же меню, которое видит человек.
Папки, настройки и автозапуск у проверок свои. Звук микрофона в файлы не пишется. Нужны ffmpeg и numpy.
"""
import atexit
import ctypes
import json
import os
import re
import subprocess
import threading
import time
import _winapi
from ctypes import wintypes
from datetime import datetime, timedelta

import numpy as np

import analyze
from check_capture import BIN, NO_ROOM, RATE, WORK, app, call, meetings, only, pcm, run

EXE = str(BIN / "reco.exe")
user32 = ctypes.WinDLL("user32")
user32.FindWindowW.restype = wintypes.HWND
user32.SendMessageTimeoutW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM, wintypes.UINT,
                                       wintypes.UINT, ctypes.POINTER(ctypes.c_size_t)]


class IconId(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("hwnd", wintypes.HWND), ("id", wintypes.UINT), ("guid", ctypes.c_byte * 16)]


# на слабом компьютере расшифровка идёт в разы дольше: во столько раз терпеливее ждём событий
SLOW = float(os.environ.get("RECO_SLOW") or 1)
# замечание analyze.py о расходе при записи
COST = "% ядра, цель до"


class Reco:
    exe = EXE

    def __init__(self, name, apps=(), *extra, start=True, **settings):
        self.home, self.extra, self.env = WORK / name, extra, {}
        self.home.mkdir()
        # обработку проверяет check_processing.py
        self.save({"apps": [a.name for a in apps], "tail_seconds": 2, "min_seconds": 2, "process": False, **settings})
        if start:
            self.start()

    def save(self, settings):
        (self.home / "settings.json").write_text(json.dumps({"log": "debug", **settings}), "utf-8")

    def settings(self):
        return json.loads((self.home / "settings.json").read_text("utf-8"))

    def start(self):
        before = len(self.events("app.started"))
        self.process = subprocess.Popen([self.exe, "--home", str(self.home), *NO_ROOM, *map(str, self.extra)],
                                        env={**os.environ, **self.env})
        atexit.register(self.process.kill)  # упавшая проверка не оставляет за собой запущенный Reco
        self.wait("app.started", count=before + 1)

    def send(self, text, expect=0):
        code = subprocess.run([self.exe, "--home", str(self.home), "--send", text], timeout=20).returncode
        assert code == expect, f"«{text}»: ответ {code} вместо {expect}"

    def events(self, name=None):
        found = []
        for path in sorted((self.home / "logs").glob("*.jsonl")):
            for line in path.read_text("utf-8").splitlines():
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if name in (None, event["ev"]):
                    found.append(event)
        return found

    def wait(self, name, seconds=12, count=1):
        end = time.monotonic() + seconds * SLOW
        while time.monotonic() < end:
            found = self.events(name)
            if len(found) >= count:
                return found[-1]["d"]
            time.sleep(0.1)
        raise AssertionError(f"{self.home.name}: нет события {name} № {count}, есть {[e['ev'] for e in self.events()][-15:]}")

    def window(self):
        hwnd = user32.FindWindowW("RecoTray", str(self.home))
        assert hwnd, "окна нет"
        return hwnd

    def message(self, code, w=0, l=0):
        answer = ctypes.c_size_t()
        assert user32.SendMessageTimeoutW(self.window(), code, w, l, 2, 10_000, ctypes.byref(answer)), "окно не ответило"
        return answer.value

    def has_icon(self):
        """Спрашивает саму панель задач."""
        who, rect = IconId(ctypes.sizeof(IconId), self.window(), 1), wintypes.RECT()
        return ctypes.windll.shell32.Shell_NotifyIconGetRect(ctypes.byref(who), ctypes.byref(rect)) == 0

    def menu(self):
        """Меню открывается и строится, пункт с таким именем не найдётся."""
        self.send("нет такого пункта", expect=2)
        return self.events("menu.shown")[-1]["d"]["items"]

    def quit(self):
        self.send("Выйти")
        assert self.process.wait(10) == 0

    def saved(self):
        return meetings(self.home / "meetings") if (self.home / "meetings").exists() else []


class Calendar:
    """Поддельный WinCal: канал с тем же устройством. `answer` получает вопрос и возвращает ответ."""

    def __init__(self, answer, name=None):
        self.answer, self.asked = answer, []
        self.name = "\\\\.\\pipe\\" + (name or os.environ["RECO_CALENDAR_PIPE"])
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            pipe = _winapi.CreateNamedPipe(self.name, _winapi.PIPE_ACCESS_DUPLEX, _winapi.PIPE_WAIT, _winapi.PIPE_UNLIMITED_INSTANCES,
                                           65536, 65536, 0, 0)
            try:
                _winapi.ConnectNamedPipe(pipe)
                text = b""
                while not text.endswith(b"\n"):
                    text += _winapi.ReadFile(pipe, 4096)[0]
                self.asked.append(json.loads(text))
                _winapi.WriteFile(pipe, json.dumps(self.answer(self.asked[-1])).encode() + b"\n")
                _winapi.ReadFile(pipe, 1)  # клиент прочитал и закрыл свой конец
            except OSError:
                pass
            finally:
                _winapi.CloseHandle(pipe)


def event(title, start, minutes=60, **more):
    """Событие календаря, `start` — секунды Unix."""
    return {"key": title, "calendar": "work", "title": title, "start": int(start * 1000), "end": int((start + minutes * 60) * 1000),
            "people": [{"name": "Анна Лесная", "me": False}, {"name": "Я Сам", "me": True}, {"name": "", "email": "v@example.com"}],
            "link": "https://ktalk.example.com/1", "allDay": False, "free": False, "response": "accepted", **more}


def windows(pid, kind):
    """Видимые окна процесса с этим классом."""
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def look(hwnd, _):
        owner, name = wintypes.DWORD(), ctypes.create_unicode_buffer(64)
        user32.GetWindowThreadProcessId(wintypes.HWND(hwnd), ctypes.byref(owner))
        user32.GetClassNameW(wintypes.HWND(hwnd), name, 64)
        if owner.value == pid and name.value == kind and user32.IsWindowVisible(wintypes.HWND(hwnd)):
            found.append(hwnd)
        return True
    user32.EnumWindows(look, 0)
    return found


def press(pid, button):
    """Нажимает кнопку в окне с вопросом."""
    end = time.monotonic() + 8
    while not (found := windows(pid, "#32770")):
        assert time.monotonic() < end, "окно с вопросом не появилось"
        time.sleep(0.05)
    time.sleep(0.3)
    user32.PostMessageW(wintypes.HWND(found[0]), 0x400 + 102, wintypes.WPARAM(button), wintypes.LPARAM(0))


def ask(reco, do, **more):
    """Просьба по каналу самого Reco, как от окна."""
    name = "\\\\.\\pipe\\" + f"reco {reco.home}".replace("\\", "/")
    with open(name, "r+b", buffering=0) as pipe:
        pipe.write(json.dumps({"do": do, **more}).encode() + b"\n")
        text = b""
        while not text.endswith(b"\n"):
            text += pipe.read(65536)
    answer = json.loads(text)
    assert "error" not in answer, f"{do}: {answer}"
    return answer["ok"]


def widget(reco):
    """Окно виджета или `None`."""
    return next(iter(windows(reco.process.pid, "RecoWidget")), None)


def named(reco, name, seconds=5):
    """Ждёт это имя на виджете."""
    end, text = time.monotonic() + seconds, ctypes.create_unicode_buffer(600)
    while time.monotonic() < end:
        user32.GetWindowTextW(wintypes.HWND(widget(reco) or 0), text, 600)
        if widget(reco) and text.value == name:
            return
        time.sleep(0.05)
    raise AssertionError(f"на виджете «{text.value}» вместо «{name}»")


def looks(reco, *signs, seconds=8):
    """Ждёт эти знаки на виджете: wait, start, rec, paused или end."""
    end, last = time.monotonic() + seconds, None
    while time.monotonic() < end:
        last = (reco.events("widget.state") or [{"d": {"signs": None}}])[-1]["d"]["signs"]
        if last == list(signs):
            return
        time.sleep(0.05)
    raise AssertionError(f"на виджете {last} вместо {list(signs)}")


def tap(reco, right):
    """Щёлкает по виджету в стольких точках от правого края."""
    time.sleep(0.4)  # ширина меняется плавно
    hwnd, rect = wintypes.HWND(widget(reco)), wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(rect))
    scale = (rect.bottom - rect.top) / 40
    spot = int(20 * scale) << 16 | int(rect.right - rect.left - right * scale)
    for message in 0x201, 0x202:
        user32.PostMessageW(hwnd, message, wintypes.WPARAM(0), wintypes.LPARAM(spot))


def gone(reco, seconds=5):
    end = time.monotonic() + seconds
    while widget(reco):
        assert time.monotonic() < end, "виджет не исчез"
        time.sleep(0.05)


def paused():
    exe = app("pause")
    reco = Reco("pause", [exe])
    fake = call(exe, 19)
    reco.wait("call.started")
    time.sleep(5)
    reco.send("Пауза")
    time.sleep(5)
    assert "Пауза: fake-pause.exe" in reco.menu()
    reco.send("Продолжить")
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    folder, meta = only(reco.home / "meetings")
    a, b = [next(e["at_ms"] for e in meta["reco"]["events"] if e["event"] == n) / 1000 for n in ("paused", "resumed")]
    for name in "mic.opus", "call.opus":
        track = np.abs(pcm(folder / name))
        part = lambda x, y: track[int(x * RATE):int(y * RATE)].max()  # noqa: E731
        # щелчок перед самой паузой кодек гасит около 0,1 с
        assert part(a + 0.2, b - 0.1) <= 3, f"{name}: звук во время паузы, {part(a + 0.2, b - 0.1)}"
        assert part(a - 1.3, a) > 60 and part(b, b + 1.3) > 60, f"{name}: пауза задела соседний звук"
    assert 4 <= meta["paused_seconds"] <= 6 and 17 <= meta["duration_seconds"] <= 19, meta
    return f"с {a:.1f} по {b:.1f} с на обеих дорожках тишина, вокруг звук цел, время не сдвинулось"


def stopped():
    exe = app("stop")
    reco = Reco("stop", [exe])
    fake = call(exe, 24, "--release-mic", 9, "--retake-mic", 12)
    reco.wait("call.started")
    time.sleep(4)
    reco.send("Остановить запись")
    first = reco.wait("call.ended")
    time.sleep(10)
    assert len(reco.events("call.started")) == 1, "запись началась снова в том же созвоне"
    reco.send("Записать сейчас")
    reco.wait("call.started", count=2)
    time.sleep(3)
    # настоящее окно с вопросом: сначала отказываемся, потом соглашаемся
    for button, events in (102, "user.refused"), (101, "call.ended"):
        before = len(reco.events(events))
        asking = subprocess.Popen([EXE, "--home", str(reco.home), "--send", "?Не сохранять эту встречу"])
        press(reco.process.pid, button)
        assert asking.wait(10) == 0
        reco.wait(events, count=before + 1)
    fake.wait()
    assert reco.wait("call.skip_ended", count=2)["why"] in ("call-ended", "app-exited")
    reco.quit()
    folder, meta = only(reco.home / "meetings")
    assert folder.name == first["folder"] and meta["stop_reason"] == "manual" and len(list(folder.parent.iterdir())) == 1
    return f"после «Стоп» ({meta['duration_seconds']} с) тот же созвон не пишется даже при новом захвате микрофона; удалённая запись исчезла"


def quiet():
    exe = app("quiet")
    reco = Reco("quiet", [exe])
    reco.send("30 минут")
    fake = call(exe, 22)
    assert reco.wait("call.skipped")["why"] == "quiet"
    assert 1700 < reco.settings()["quiet_until"] - time.time() <= 1800
    reco.quit()
    reco.start()
    reco.wait("call.skipped", count=2)
    time.sleep(2)
    assert not reco.saved() and "Не записываю до" in reco.menu()
    reco.send("Включить запись сейчас")
    reco.wait("call.started")
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    only(reco.home / "meetings")
    assert reco.settings()["quiet_until"] is None
    return "созвон пропущен, запрет пережил перезапуск, после «Включить запись» тот же созвон пишется"


def manual():
    fake = call(app("manual"), 18)
    reco = Reco("manual")
    assert "Отметь программы" in reco.menu()
    time.sleep(1)
    reco.send("Записать сейчас")
    reco.wait("call.started")
    time.sleep(7)
    reco.send("Остановить запись")
    reco.wait("call.ended")
    reco.quit()
    fake.wait()
    _, meta = only(reco.home / "meetings")
    r = meta["reco"]
    assert (meta["trigger"], meta["system_audio"], meta["process_family"], r["call"]["source"]) == ("manual", "all", None, "everything"), meta
    assert r["heard_seconds"]["call"] >= 5 and r["heard_seconds"]["mic"] >= 5 and not r["warnings"], r
    return f"без выбранных программ записано {meta['duration_seconds']} с, звук на обеих дорожках"


def countdown():
    """Созвон закончился: отсчёт виден, время стоит, запись закрывается на нуле. Вернувшийся созвон его отменяет."""
    exe, again = app("countdown"), app("again")
    reco, second = Reco("countdown", [exe], tail_seconds=8), Reco("again", [again], tail_seconds=8)
    fake, other = call(exe, 24, "--leave", 5), call(again, 17, "--leave", 4, "--return", 10)
    call(app("music"), 22, "--no-mic")  # чужой звук после созвона не повод писать всё подряд
    shown = reco.wait("call.closing", 15)
    # отсчёт показан после 3 секунд тишины, а срок идёт от микрофона: последний щелчок бывает почти на секунду раньше
    assert 3_500 <= shown["left_ms"] <= 6_000, shown
    looks(reco, "end")
    seen = []
    for _ in range(2):
        items = reco.menu()
        tip = reco.events("menu.shown")[-1]["d"]["tip"]
        seen.append((int(re.search(r"Закрою через (\d+) с: fake-countdown.exe, (\d:\d\d)", items)[1]), re.search(r"exe, (\d:\d\d)", items)[1]))
        assert re.fullmatch(r"Reco закроет запись через \d с", tip), tip
        time.sleep(1.5)
    (left, clock), (later, same) = seen
    assert 1 <= left - later <= 2 and clock == same, seen
    end = reco.wait("call.ended")
    assert end["reason"] == "call-ended" and 8_000 <= end["tail_ms"] <= 8_400, end
    assert abs(end["duration_ms"] / 1000 - (int(clock[0]) * 60 + int(clock[2:]))) <= 1.1, (end, clock)
    other.wait()
    second.wait("call.ended")
    assert [e["d"]["left_ms"] is None for e in second.events("call.closing")] == [False, True], second.events("call.closing")
    fake.wait()
    reco.quit()
    second.quit()
    only(second.home / "meetings")
    assert not reco.events("notice") + second.events("notice"), reco.events("notice") + second.events("notice")
    return f"время записи встало на {clock}, закрыта через {end['tail_ms'] / 1000:.1f} с тишины, вернувшийся созвон отсчёт отменил"


def stop_countdown():
    """«Стоп» во время отсчёта: тишины в записи нет, а следующий созвон пишется, как только вышел прежний срок."""
    exe = app("hurry")
    reco = Reco("hurry", [exe], tail_seconds=10)
    fake = call(exe, 24, "--leave", 5, "--return", 17)
    left = reco.wait("call.closing", 15)["left_ms"] / 1000
    began = time.monotonic()
    time.sleep(2.5)
    reco.send("Остановить запись")
    end = reco.wait("call.ended")
    assert end["reason"] == "manual" and 4_500 <= end["tail_ms"] <= 7_500 and end["duration_ms"] <= 7_000, end
    reco.wait("call.skip_ended")
    took = time.monotonic() - began
    assert abs(took - left) <= 1.5, f"прежний созвон отпущен через {took:.1f} с, по отсчёту {left:.1f}"
    reco.wait("call.started", count=2)
    fake.wait()
    reco.wait("call.ended", count=2)
    reco.quit()
    assert len(reco.saved()) == 2, reco.saved()
    return f"записано {end['duration_ms'] / 1000:.1f} с без {end['tail_ms'] / 1000:.1f} с тишины, следующий созвон пишется"


def failed():
    exe = app("fail")
    reco = Reco("fail", [exe], "--fail-at", 6)
    fake = call(exe, 24)
    reco.wait("call.started", count=2, seconds=25)
    fake.wait()
    reco.wait("call.ended")
    reco.quit()
    (_, first), (_, second) = reco.saved()
    assert first["stop_reason"] == "recovered" and first["ended"] and first["duration_seconds"] >= 3, first
    began, ended, again = (datetime.fromisoformat(t) for t in (first["started"], first["ended"], second["started"]))
    assert abs((ended - began).total_seconds() - first["duration_seconds"]) <= 1.1, first
    assert second["stop_reason"] == "call-ended" or second["stop_reason"] == "app-exited", second
    assert any(e["d"]["title"] == "Запись прервалась" for e in reco.events("notice"))
    return f"запись прервалась на 6-й секунде, {first['duration_seconds']} с спасено, новая началась через {(again - ended).total_seconds():.0f} с"


def wall(meta, key):
    return datetime.fromisoformat(meta[key]).timestamp()


def beats(folder, meta):
    """Когда внутри секунды щёлкал поддельный созвон, по часам ПК."""
    track = np.abs(pcm(folder / "call.opus"))
    loud = np.flatnonzero(track > 60)
    starts = loud[np.flatnonzero(np.diff(loud, prepend=-RATE) > RATE // 2)][1:]
    return (starts / RATE + wall(meta, "started")) % 1


def next_call():
    exe = app("next")
    reco = Reco("next", [exe], tail_seconds=8)
    # вторая встреча сразу после первой, потом выход и возвращение в неё же, и у программы сменился статус
    call(exe, 45, "--window", 1, 0, 22, "Программа — на связи", "--window", 1, 22, 99, "Программа — занят",
         "--window", 2, 0, 7, "Встреча · Планёрка", "--mic-off", 7, 9, "--window", 3, 9, 20, "Встреча · Ретро",
         "--mic-off", 20, 22, "--window", 4, 22, 99, "Встреча · Ретро").wait()
    reco.wait("call.ended", count=2)
    reco.quit()
    (a, first), (b, second) = reco.saved()
    assert (first["stop_reason"], second["stop_reason"]) == ("next-call", "app-exited"), (first, second)
    seams = [(e["d"]["next"], e["d"]["by"]) for e in reco.events("call.seam")]
    assert seams == [(True, "title"), (False, "title")], seams
    gap = wall(second, "started") - wall(first, "ended")
    assert -0.01 <= gap <= 2.5 and 5 <= first["duration_seconds"] <= 9 and second["duration_seconds"] >= 35, (gap, first, second)
    for folder, meta in (a, first), (b, second):
        for name in "mic", "call":
            real, said = len(pcm(folder / f"{name}.opus")) / RATE, meta["reco"][name]["file"]["duration_ms"] / 1000
            assert abs(real - said) <= 0.05, f"{folder.name}/{name}: в файле {real:.2f} с, в meta.json {said:.2f} с"
    # на занятом компьютере сам созвон запинается посреди встречи, поэтому сравниваются соседние щелчки
    shift = (beats(b, second)[0] - beats(a, first)[-1] + 0.5) % 1 - 0.5
    assert abs(shift) <= 0.06, f"вторая запись сдвинута на {shift * 1000:.0f} мс"
    text = (reco.home / "logs").glob("*.jsonl").__next__().read_text("utf-8")
    assert "Ретро" not in text and "на связи" not in text, "заголовок окна попал в журнал"
    return f"две записи, между ними {gap:.1f} с, звук на месте ({shift * 1000:+.0f} мс); перезаход в ту же встречу запись не делит"


def unwanted():
    exe = app("unwanted")
    reco = Reco("unwanted", [exe], tail_seconds=8)
    fake = call(exe, 35, "--window", 1, 0, 99, "Программа", "--window", 2, 0, 7, "Встреча · А", "--mic-off", 7, 9,
                "--window", 3, 9, 18, "Встреча · Б", "--mic-off", 18, 20, "--window", 4, 20, 99, "Встреча · В")
    reco.wait("call.started")
    time.sleep(10)
    # следующая встреча только началась, Reco её ещё не отделил: удалить надо её, а не прошлую
    asking = subprocess.Popen([EXE, "--home", str(reco.home), "--send", "?Не сохранять эту встречу"])
    press(reco.process.pid, 101)
    assert asking.wait(10) == 0
    assert reco.wait("call.skip_ended", seconds=25)["why"] == "next-call"
    fake.wait()
    reco.wait("call.ended", count=3)
    reco.quit()
    reasons = [m["stop_reason"] for _, m in reco.saved()]
    assert reasons == ["next-call", "app-exited"] and len(list((reco.home / "meetings").iterdir())) == 2, reasons
    return "«Не сохранять» на второй встрече первую не трогает, третья снова пишется"


def brink():
    exe = app("brink")
    reco = Reco("brink", [exe], tail_seconds=8)
    fake = call(exe, 24, "--window", 1, 0, 99, "Программа", "--window", 2, 0, 8, "Встреча · А", "--mic-off", 8, 10,
                "--window", 3, 14, 99, "Встреча · Б")
    reco.wait("call.mic", count=2)
    # микрофон снова занят, а окна следующей встречи ещё нет: та же она или другая, не знает никто
    ask(reco, "discard", id=ask(reco, "state")["calls"][0]["id"])
    fake.wait()
    reco.wait("call.ended", count=2)
    reco.quit()
    _, meta = only(reco.home / "meetings")
    assert meta["stop_reason"] == "next-call" and 6 <= meta["duration_seconds"] <= 9.5, meta
    assert reco.events("call.seam")[0]["d"]["by"] == "user", reco.events("call.seam")
    assert "Удалена только последняя встреча" in [e["d"]["title"] for e in reco.events("tray.notice")]
    return "«Не сохранять» через миг после перехода: прошлая встреча осталась"


def titled():
    """Название из заголовка окна: он важнее времени в календаре."""
    exe, now, name = app("title"), time.time(), os.environ["RECO_CALENDAR_PIPE"] + "-title"
    # три встречи на одно время, а позвали на четвёртую. Следующая — одна из трёх, и по времени она не первая
    events = [event("Планёрка", now - 60), event("Обзор бюджета", now - 60, link=None), event("Ретро по теплицам", now - 60, people=[], link=None)]
    Calendar(lambda q: {"events": events, "missing": []}, name)
    reco = Reco("title", [exe], start=False)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.start()
    fake = call(exe, 46, "--window", 1, 0, 99, "Программа: я.сам · в сети", "--window", 2, 0, 2, "abc-defg-hij", "--window", 2, 2, 9, "Срочный разбор",
                "--mic-off", 9, 14, "--window", 3, 14, 40, "(2) Ретро по теплицам и поливу", "--mic-off", 40, 99)
    # микрофон вернулся на 14-й секунде, новому окну верят через 8: раньше 22-й секунды запись не разделится
    reco.wait("call.ended", 30)
    matched = lambda: [(e["d"]["live"], e["d"]["topic"], e["d"]["by_topic"], e["d"]["found"]) for e in reco.events("calendar.matched")]
    end = time.time() + 40
    while (True, "window", True, True) not in matched() and time.time() < end:
        time.sleep(0.2)
    live = ask(reco, "state")["calls"]
    assert live and (True, "window", True, True) in matched(), (live, matched())
    folder = reco.home / "meetings" / live[0]["folder"]
    draft = json.loads((folder / ".reco.json").read_text("utf-8"))
    assert draft["calendar"]["title"] == "Ретро по теплицам" and "meta.json" not in os.listdir(folder), draft
    fake.wait()
    reco.wait("call.ended", count=2)
    end = time.time() + 10
    while len([m for m in matched() if not m[0]]) < 2 and time.time() < end:
        time.sleep(0.2)
    reco.quit()
    (_, first), (_, second) = reco.saved()
    assert first["reco"]["window"] == {"title": "Срочный разбор", "names": True} and "calendar" not in first and first["title"] is None, first
    assert first["reco"]["other_event"]["title"] in ("Планёрка", "Обзор бюджета"), first
    assert second["calendar"]["title"] == "Ретро по теплицам", second
    said = [(e["d"]["from"], e["d"]["why"]) for e in reco.events("name.chosen")]
    assert ("window", "window") in said and ("calendar", "topic") in said, said
    text = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not re.search("Срочный|Ретро|Планёрка|Обзор", text), "тема попала в журнал"
    return "четвёртая встреча названа по окну, а не по календарю; похожая нашлась ещё во время записи"


def popups():
    """Всплывающее окно и напоминание о следующей встрече не отменяют верно выбранное событие календаря."""
    exe, now, name = app("popups"), time.time(), os.environ["RECO_CALENDAR_PIPE"] + "-popups"
    Calendar(lambda q: {"events": [event("Планёрка", now - 60), event("Вечером", now + 5 * 3600)], "missing": []}, name)
    reco = Reco("popups", [exe], start=False)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.start()
    fake = call(exe, 42, "--window", 1, 0, 99, "Программа: я.сам · в сети", "--window", 2, 0, 31, "Встреча · abc-defg-hij",
                "--popup", 7, 22, 29, "Меню окна", "--window", 8, 25, 32, "Скоро следующая", "--mic-off", 31, 99, "--sound-until", 31)
    ended = reco.wait("call.ended", 60)
    fake.wait()
    end = time.time() + 10
    while [e["d"]["live"] for e in reco.events("calendar.matched")][-1:] != [False] and time.time() < end:
        time.sleep(0.2)
    reco.quit()
    (folder, meta), = reco.saved()
    assert meta["calendar"]["title"] == "Планёрка" and "window" not in meta["reco"], (meta, ended)
    topic, = [e["d"] for e in reco.events("call.topic")]
    assert (topic["when"], topic["from"], topic["why"]) == ("end", None, "none"), topic
    state = json.loads((folder / ".reco.json").read_text("utf-8"))
    window, last = next(n for n in state["name_log"] if n["ev"] == "call.topic"), state["name_log"][-1]
    whys = {v["text"]: v["why"] for v in window["variants"]}
    # окно без заголовка полосы не видно в Alt+Tab, а напоминание — обычное окно, но мелькнуло в конце
    assert whys == {"Программа: я.сам · в сети": "main", "Встреча · abc-defg-hij": "room", "Меню окна": "service", "Скоро следующая": "brief"}, whys
    assert {e["text"]: e["why"] for e in last["events"]} == {"Планёрка": "chosen", "Вечером": "time"}, last
    chosen, = [e["d"] for e in reco.events("name.chosen")]
    assert (chosen["was"], chosen["from"], chosen["why"]) == ("none", "calendar", "time"), chosen
    text = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not re.search("Планёрка|Вечером|Меню окна|Скоро|abc-defg", text), "слова попали в журнал"
    return "меню и напоминание не стали темой, событие календаря осталось, причины записаны"


def by_calendar():
    exe, events, name = app("agenda"), [], os.environ["RECO_CALENDAR_PIPE"] + "-agenda"
    fake = Calendar(lambda q: {"events": events, "missing": []}, name)
    reco = Reco("agenda", [exe], start=False, tail_seconds=8)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.start()
    # созвон проверки короче минуты, и заранее зашли бы в обе: первую выдают участники и ссылка.
    # Время считается от созвона: на занятом компьютере Reco запускается несколько секунд
    now = time.time()
    events += [event("Планёрка", now - 2, 11 / 60), event("Ретро", now + 12, 30, people=[], link=None)]
    call(exe, 34, "--mic-off", 8, 10).wait()
    reco.wait("call.ended", count=2)
    reco.quit()
    (_, first), (_, second) = reco.saved()
    seam = reco.events("call.seam")[0]["d"]
    assert (seam["next"], seam["by"]) == (True, "calendar") and fake.asked, seam
    assert abs(wall(second, "started") - wall(first, "ended")) <= 2.5 and 6 <= first["duration_seconds"] <= 10, (first, second)
    return "окон нет, встречи разделены по календарю"


def floating():
    """Виджет: ждёт созвон, на записи имя видно и правится, выбор человека доходит до meta.json."""
    exe, now, name = app("float"), time.time(), os.environ["RECO_CALENDAR_PIPE"] + "-float"
    events = [event("Планёрка", now - 60), event("Ретро", now - 30, people=[{"name": "Борис Дальний", "me": False}]), event("Обзор", now + 3600)]
    fake = Calendar(lambda q: {"events": events, "missing": []}, name)
    reco = Reco("float", [exe], start=False)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.start()
    named(reco, "Reco ждёт созвон")
    talk = call(exe, 20)
    folder = reco.wait("call.started")["folder"]
    looks(reco, "start")
    looks(reco, "rec")
    hwnd, kind = wintypes.HWND(widget(reco)), wintypes.DWORD()
    assert user32.GetWindowDisplayAffinity(hwnd, ctypes.byref(kind)) and kind.value == 0x11, "виджет виден при показе экрана"
    assert user32.GetForegroundWindow() != hwnd.value, "виджет забрал фокус"
    offer = ask(reco, "events", id=folder)
    assert [[e["event_title"] for e in offer[k]] for k in ("live", "near")] == [["Планёрка", "Ретро"], ["Обзор"]] and fake.asked, offer
    ask(reco, "choose", id=folder, event=offer["live"][1])
    named(reco, "Ретро")
    was = ask(reco, "choose", id=folder, title="Своё имя")
    named(reco, "Своё имя")
    ask(reco, "unchoose", id=folder, was=was)
    named(reco, "Ретро")
    ask(reco, "set", values={"widget": False})
    gone(reco)
    ask(reco, "set", values={"widget": True})
    named(reco, "Ретро")
    talk.wait()
    reco.wait("call.ended")
    named(reco, "Reco ждёт созвон")
    assert len(reco.events("widget.shown")) == 3, "виджет пересоздан без причины"
    time.sleep(1)  # подбор по календарю в конце записи
    reco.quit()
    _, meta = only(reco.home / "meetings")
    assert (meta["title"], meta["calendar"]["title"], meta["calendar"]["attendees"]) == (None, "Ретро", ["Борис Дальний"]), meta
    text = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert "Ретро" not in text and "Своё имя" not in text, "имя встречи попало в журнал"
    return "имя выбрано из календаря, заменено своим и возвращено, подбор в конце записи его не сменил, выключатель работает"


def buttons():
    """Кнопки виджета и его меню: отказ на отсчёте, пауза, продолжение, остановка. Панель задач забрала окно — оно вернётся."""
    exe = app("buttons")
    reco = Reco("buttons", [exe], start=False, min_seconds=4)
    reco.env = {"RECO_WIDGET": "room=150"}
    reco.start()
    looks(reco, "wait")
    assert reco.events("widget.state")[-1]["d"]["size"] == "tight", "в тесноте виджет остался широким"
    talk = call(exe, 4)
    looks(reco, "start")
    tap(reco, 20)
    looks(reco, "wait")
    named(reco, "Reco не записывает этот созвон")
    assert reco.wait("call.ended")["reason"] == "discarded", reco.events("call.ended")
    talk.wait()
    named(reco, "Reco ждёт созвон")
    talk = call(exe, 14)
    looks(reco, "rec")
    tap(reco, 20)
    looks(reco, "paused")
    tap(reco, 48)
    looks(reco, "rec")
    user32.PostMessageW(wintypes.HWND(widget(reco)), 0x205, wintypes.WPARAM(0), wintypes.LPARAM(20 << 16 | 20))
    time.sleep(0.5)
    for key in 0x28, 0x0D:  # вниз — «Пауза», потом Enter
        user32.PostMessageW(wintypes.HWND(widget(reco)), 0x100, wintypes.WPARAM(key), wintypes.LPARAM(0))
    looks(reco, "paused")
    user32.PostMessageW(wintypes.HWND(widget(reco)), 0x10, wintypes.WPARAM(0), wintypes.LPARAM(0))
    gone(reco)
    reco.message(user32.RegisterWindowMessageW("TaskbarCreated"))
    named(reco, "Без имени")
    tap(reco, 20)
    looks(reco, "wait")
    assert reco.wait("call.ended", count=2)["reason"] == "manual", reco.events("call.ended")
    talk.wait()
    reco.quit()
    only(reco.home / "meetings")
    return "отказ, пауза, продолжение и остановка работают, меню тоже, после перезапуска панели задач виджет вернулся"


def chosen():
    exe = app("choose")
    reco = Reco("choose", (), "--min-free", 10 ** 9)
    fake = call(exe, 16)
    end = time.monotonic() + 8
    while exe.name not in str(reco.events("mic.users")) and time.monotonic() < end:
        time.sleep(0.1)
    reco.send(exe.name)
    reco.wait("call.started")
    assert reco.settings()["apps"] == [exe.name]
    assert reco.has_icon(), "панель задач не знает значка"
    reco.message(user32.RegisterWindowMessageW("TaskbarCreated"))
    assert reco.has_icon(), "значок пропал после перезапуска панели задач"
    twin = subprocess.run([EXE, "--home", str(reco.home)], timeout=10).returncode
    assert twin == 0 and len(reco.events("app.started")) == 1, "вторая копия начала работать"
    reco.send(exe.name)
    assert reco.settings()["apps"] == []
    fake.wait()
    assert reco.wait("call.ended")["duration_ms"] > 9_000, "снятая отметка оборвала запись"
    assert any(e["d"]["title"] == "Мало места" for e in reco.events("notice"))
    reco.quit()
    only(reco.home / "meetings")
    return "программа отмечена посреди созвона, и он пишется; вторая копия не запускается; о малом месте предупреждение"


def shutdown():
    exe = app("off")
    reco = Reco("off", [exe])
    fake = call(exe, 14)
    reco.wait("call.started")
    time.sleep(5)
    reco.send("закрыться-если-свободен", expect=3)
    assert reco.message(0x11) == 1, "Reco мешает выключению"
    started = time.monotonic()
    reco.message(0x16, 1)
    took = time.monotonic() - started
    reco.process.kill()  # дальше процесс снимает сама Windows
    fake.wait()
    _, meta = only(reco.home / "meetings")
    assert meta["stop_reason"] == "shutdown" and meta["duration_seconds"] >= 4 and took < 4, (took, meta)
    return f"запись закрыта за {took:.1f} с, обновление во время записи отложено"


def idle():
    reco = Reco("idle", [app("idle")], "--seconds", 12)
    reco.process.wait(30)
    end = reco.wait("app.stopped")
    assert end["in_ram_mb"] <= 15, end
    return f"за 12 с процессор {end['cpu_ms']:.0f} мс, память {end['in_ram_mb']:.1f} МБ в ОЗУ, {end['private_mb']:.1f} МБ выделено"


def cost():
    """Цель по процессору проверяется здесь: в общей ступени Reco осматривает микрофоны на каждый чужой созвон."""
    exe, since = app("cost"), datetime.now().astimezone() - timedelta(seconds=5)
    reco = Reco("cost", [exe])
    call(exe, 24).wait()
    reco.wait("call.ended")
    reco.quit()
    first, *_, last = reco.events("call.levels")
    spent = last["d"]["cpu_ms"] - first["d"]["cpu_ms"]
    share = spent / (datetime.fromisoformat(last["t"]) - datetime.fromisoformat(first["t"])).total_seconds() / 10
    over = [what for _, _, what, _ in analyze.analyze(reco.home, since, tests=True)[2] if COST in what]
    # цель задана для обычного ПК, слабый её не держит
    assert SLOW > 1 or not over, over
    return f"{share:.1f} % ядра"


def journal():
    since = datetime.now().astimezone() - timedelta(minutes=10)
    expected = {"pause": None, "stop": "не сохранена по просьбе", "quiet": None, "manual": None, "off": None, "countdown": None, "again": None, "hurry": None, "popups": None, "float": "название поправил человек",
                "next": "разделены по окну", "unwanted": "не сохранена по просьбе", "agenda": "разделены по календарю", "brink": "не сохранена по просьбе", "title": "разделены по окну",
                "fail": "запись прервалась ошибкой", "choose": "мало места на диске"}
    for name, text in expected.items():
        runs, _, found, _ = analyze.analyze(WORK / name, since, tests=True)
        # событие об отпущенном микрофоне Windows изредка теряет сама
        # расход меряет cost(): здесь он завышен соседними созвонами
        lines = [f"{kind} {what}" for kind, _, what, _ in found if not what.startswith("Windows промолчала") and COST not in what]
        ok = runs and len(lines) <= (3 if text else 0) and any((text or "") in line for line in lines or [""])
        assert ok, f"{name}: ждали {text or 'тишины'}, есть {lines}"
    return "оба нарочных сбоя, удаления, деления и правка названия названы, в остальных работах замечаний нет"


if __name__ == "__main__":
    run({"пауза": paused, "отсчёт": countdown, "стоп при отсчёте": stop_countdown, "стоп посреди созвона": stopped, "не записывать до": quiet, "запись вручную": manual,
         "следующая сразу": next_call, "не сохранять вторую": unwanted, "не сохранять на стыке": brink, "название из окна": titled, "всплывающее окно": popups, "стык по календарю": by_calendar, "сбой записи": failed, "виджет": floating, "выбор программ": chosen, "выключение Windows": shutdown},
        {"простой": idle, "расход записи": cost, "кнопки виджета": buttons, "разбор журнала": journal}, common=True)
