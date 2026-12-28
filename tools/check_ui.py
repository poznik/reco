"""Проверка окна Reco на вымышленных встречах, около минуты.

    python tools/build.py && python tools/build.py window && python tools/check_ui.py [СЦЕНАРИЙ…]
    python tools/check_ui.py --shots ПАПКА     заодно снимает экраны

Встречи берутся из макета prototype/ui/assets/data.js, дни сдвигаются к сегодняшнему. Папка и настройки свои.
Окно само нажимает свои кнопки по именам (ключ `--script`), снимает и закрывается. Нужны node и ffmpeg.
Звук проверочных встреч почти неслышный: проигрыватель включается по-настоящему.
"""
import atexit
import ctypes
import json
import math
import os
import pathlib
import random
import re
import subprocess
import sys
import threading
import time
from datetime import date, datetime, timedelta
from http.server import ThreadingHTTPServer

import analyze
from check_capture import BIN, WORK, app, call, run
import check_speech as speech
from check_processing import MODELS, Calendar, Service, models, tracks
from check_tray import Reco, ask, event, looks, named, user32, widget

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI = str(BIN / "ui/reco-ui.exe")
SHOTS = None
HEADS = {"about": "О чём была встреча", "points": "Ключевые моменты", "decisions": "Решения", "tasks": "Задачи", "open": "Открытые вопросы"}


def mock():
    """Данные макета."""
    if ready := os.environ.get("RECO_MOCK"):  # на ПК без node
        return json.loads(pathlib.Path(ready).read_text("utf-8"))
    code = ("const fs=require('fs'),vm=require('vm'),c={};vm.createContext(c);"
            "vm.runInContext(fs.readFileSync(process.argv[1],'utf8')+';globalThis.A={m:MEETINGS,a:APPS,today:TODAY,pairs:PAIRS}',c);"
            "process.stdout.write(JSON.stringify(c.A))")
    done = subprocess.run(["node", "-e", code, str(ROOT / "prototype/ui/assets/data.js")], capture_output=True, check=True)
    return json.loads(done.stdout)


def sound(folder, seconds, volume):
    """Две дорожки: гудок с паузами вместо речи. Кодируется один кусок, дальше он повторяется без перекодирования."""
    for name, tone, on in [("mic", 300, "lt(t,5)"), ("call", 200, "between(t,6,15)")]:
        piece = folder.parent.parent / f"{name} {volume}.opus"
        if not piece.exists():
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i",
                            f"aevalsrc='{volume}*sin(2*PI*{tone}*t)*{on}*(0.4+0.6*abs(sin(t)))':s=48000:d=17", "-c:a", "libopus",
                            "-b:a", "16k", str(piece)], check=True)
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-stream_loop", "-1", "-i", str(piece), "-t", str(seconds), "-c", "copy",
                        str(folder / f"{name}.opus")], check=True)


def write(path, value):
    path.write_text(value if isinstance(value, str) else json.dumps(value, ensure_ascii=False, indent=2), "utf-8")


def meetings(root, pair=None):
    """Раскладывает встречи макета по папкам. Возвращает имя папки по номеру встречи в макете.
    `pair` — ситуация с двумя встречами подряд: тогда остальных только три."""
    data = mock()
    if pair:
        data["m"] = data["pairs"][pair] + [m for m in data["m"] if m["id"] in ("m03", "m05", "m06")]
    shift = date.today() - date.fromisoformat(data["today"])
    names = {}
    for m in data["m"]:
        if m["status"] == "rec":
            continue
        start = datetime.fromisoformat(f"{m['date']}T{m['start']}:00") + shift
        folder = root / start.strftime("%Y.%m.%d-%H%M")
        folder.mkdir(parents=True)
        names[m["id"]] = folder.name
        length = m["min"] * 60 + 7
        event = {"title": m["topic"], "event_title": m["topic"], "attendees": m["people"]} if m["topic"] and m["cal"] else None
        meta = {"started": start.astimezone().isoformat(), "duration_seconds": length, "process_family": data["a"][m["app"]]["exe"],
                "calendar": event, "reco": {"warnings": [], "heard_seconds": {"mic": 60, "call": 0 if m.get("partial") else 60}}}
        if m["topic"] and not event:
            meta["title"] = m["topic"]
        if alt := m.get("alt"):
            other = datetime.fromisoformat(f"{m['date']}T{alt['time'][:5]}") + shift
            meta["reco"]["other_event"] = {"title": alt["topic"], "event_title": alt["topic"], "attendees": alt["people"],
                                           "start": int(other.timestamp() * 1000), "end": int((other + timedelta(minutes=30)).timestamp() * 1000)}
        write(folder / "meta.json", meta)
        lines, keys = m["lines"], list(m["speakers"])
        if lines:
            segments = []
            for i, (at, who, text, *_) in enumerate(lines):
                end = min(at + max(2, len(text) / 14), lines[i + 1][0] - .3 if i + 1 < len(lines) else length)
                one = {"start_ms": int(at * 1000), "end_ms": int(end * 1000), "text": text, "speaker": "me" if who == "me" else "them"}
                if who != "me" and "split" not in m:
                    one["voice"] = keys.index(who) + 1
                segments.append(one)
            write(folder / "transcript.json", {"model": "gigaam-v4", "segments": segments})
            write(folder / "transcript.md", "\n".join(s["text"] for s in segments))
            voices = {str(i + 1): s["name"] for i, s in enumerate(m["speakers"].values()) if s.get("name")}
            write(folder / "speakers.json", {"names": {"me": None, "them": None}, "voices": voices})
        if s := m.get("summary"):
            parts = []
            for key, head in HEADS.items():
                body = s.get(key) or "Нет."
                parts.append(f"## {head}\n" + (body if isinstance(body, str) else "\n".join(f"- {t}" for t in body)))
            write(folder / "summary.md", "\n\n".join(parts) + "\n")
        if m["status"] == "err":
            stage = "summary" if lines and not m.get("partial") else "text"
            write(folder / ".reco.json", {stage: {"tries": 2, "next": None, "kind": "limit" if stage == "summary" else "job",
                                                  "text": "исчерпан лимит claude" if stage == "summary" else "модель остановилась на 14-й минуте"}})
        if not m.get("noaudio"):
            if m["id"] in ("m02", "m07"):
                sound(folder, length, .5)
            elif m["id"] in ("m03", "m05", "m21", "m22"):
                sound(folder, length, .001)
            else:
                for track in ("mic", "call"):
                    (folder / f"{track}.opus").write_bytes(b"")
    return names


def home(name, apps=("peregovorka.exe", "pereklichka.exe"), pair=None, dress=None, **settings):
    """Свой Reco с вымышленными встречами. `dress` дополняет их до запуска."""
    reco = Reco(name, start=False, **{"process": False, "summary": {"via": "ollama"}, **settings})
    reco.save({**reco.settings(), "apps": apps})
    reco.names = meetings(reco.home / "meetings", pair)
    if dress:
        dress(reco)
    reco.start()
    return reco


def healthy(reco):
    """Окно само пишет свои ошибки в журнал. Шаги могли пройти и с ними."""
    faults = [(e["ev"], e["d"]) for e in reco.events() if e["lvl"] == "error" and e["ev"].startswith("window.")]
    assert not faults, faults


def sweep(reco):
    """Закрывает окна этой проверки, которые открыл сам Reco: оставшееся окно держит файлы сборки."""
    find = "Get-CimInstance Win32_Process -Filter \"Name='reco-ui.exe'\" | Where-Object { $_.CommandLine -like '*%s*' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"
    subprocess.run(["powershell", "-NoProfile", "-Command", find % reco.home], check=True)


def rehearse(reco, *steps, first="--main", ui=UI):
    """Окно выполняет шаги. Возвращает то, что оно записало."""
    script = reco.home / f"шаги-{time.monotonic_ns()}.json"
    write(script, list(steps))
    begun = time.monotonic()
    ui = subprocess.Popen([ui, *first.split(" "), "--home", str(reco.home), "--script", str(script)])
    done = pathlib.Path(str(script) + ".done")
    try:
        while not done.exists():
            assert ui.poll() is None, f"окно закрылось с кодом {ui.returncode}"
            assert time.monotonic() - begun < 90, "окно не закончило шаги"
            time.sleep(.1)
        code = ui.wait(15)
    finally:
        ui.kill()
    log = json.loads(done.read_text("utf-8"))
    bad = [f"{json.dumps(s['step'], ensure_ascii=False)}: {s['error']}" for s in log if "error" in s]
    assert not bad, "; ".join(bad)
    assert code == 0 and reco.events("window.closed"), f"окно закрылось с кодом {code}"
    healthy(reco)
    return [s for s in log if "text" in s or "cut" in s]


def words(shot):
    return "\n".join(shot["text"])


def disk(reco, m, name):
    path = reco.home / "meetings" / reco.names[m] / name
    return json.loads(path.read_text("utf-8")) if name.endswith("json") else path.read_text("utf-8")


def edits():
    """Правки уходят в файлы встречи, «Вернуть» возвращает прежние."""
    look = lambda n: {"shot": str(SHOTS / f"e-{n}.png")} if SHOTS else {}
    reco = home("edits")
    m = reco.names
    before = {n: disk(reco, "m03", n) for n in ("meta.json", "speakers.json", "summary.md")}
    rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "На это же время"},
        # замена встречи и возврат
        {"press": "Это она", "until": "Тема и участники заменены"}, {"until": "Софья Вербина, Глеб Ольховский"},
        {"press": "Вернуть", "until": "Марина Осокина, Тимур Бережной, Лев Гречишников"},
        # тема
        {"press": "Изменить тему", "wait": 200}, {"fill": ["Тема встречи", "Запуск  весной"]}, {"focus": "Настройки"}, {"until": "Тема сохранена"},
        # имя: сначала из участников, потом своё
        {"press": "Назвать собеседника: Собеседник 3", "until": "Кто это?"}, {"press": "Лев Гречишников", "until": "Собеседник 3 теперь Лев Гречишников"},
        {"press": "Исправить имя: Марина Осокина", "wait": 300}, {"fill": ["имя", "Марина Лесная"], "wait": 300}, {"press": "Применить", "until": "теперь Марина Лесная"},
        # итоги
        {"press": "Изменить итоги", "wait": 200}, {"fill": ["Решения", "Первое\r  Подпункт\rВторое"]}, {"press": "Сохранить", "until": "Итоги сохранены"},
        {"until": "Подпункт"})
    after = {n: disk(reco, "m03", n) for n in before}
    assert after["meta.json"]["calendar"]["title"] == "Запуск весной", after["meta.json"]
    # окно закрывают посреди правки темы
    rehearse(reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m05']}", "wait": 500}, {"press": "Изменить тему", "wait": 200},
             {"fill": ["Тема встречи", "Недописанная тема"]})
    assert "Недописанная тема" in json.dumps(disk(reco, "m05", "meta.json"), ensure_ascii=False), "тема потерялась при закрытии окна"
    assert after["speakers.json"]["voices"] == {"1": "Марина Лесная", "2": "Тимур Бережной", "3": "Лев Гречишников"}, after["speakers.json"]
    assert "## Решения\n- Первое\n  - Подпункт\n- Второе\n" in after["summary.md"], after["summary.md"]
    assert before["meta.json"]["reco"]["other_event"] == after["meta.json"]["reco"]["other_event"], "возврат не вернул вторую встречу"
    assert "Собеседник 3" in before["summary.md"] and "Собеседник 3" not in after["summary.md"], "имя не попало в итоги"
    # одно имя у двух голосов: строка одна, новое имя получают оба
    rename = lambda old, new, said: ({"press": f"Исправить имя: {old}", "wait": 300}, {"fill": ["имя", new], "wait": 300}, {"press": "Применить", "until": said})
    rehearse(reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"},
             *rename("Лев Гречишников", "Марина Лесная", "теперь Марина Лесная"), {"wait": 300, **look("одна строка")},
             *rename("Марина Лесная", "Вера Новая", "теперь Вера Новая"))
    cast = lambda: disk(reco, "m03", "speakers.json")["voices"]
    assert cast() == {"1": "Вера Новая", "2": "Тимур Бережной", "3": "Вера Новая"}, cast()
    text = disk(reco, "m03", "summary.md")
    assert "Вера Новая" in text and "Марина Лесная" not in text, "имя двух голосов не сменилось в итогах"
    # один из двух голосов оказался другим человеком: кто из них в итогах, неизвестно, и они не меняются
    apart = ({"press": "Исправить имя: Вера Новая", "until": "Голос 2", "wait": 300, **look("два голоса")},
             {"press": "Это другой человек: голос 2", "until": "в итогах осталось «Вера Новая»"})
    page = {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"}
    rehearse(reco, {"size": [1440, 900], "until": "Сегодня"}, page, *apart, {"until": "Собеседник 3"}, {"press": "Вернуть", "gone": "Собеседник 3"})
    assert list(cast().values()).count("Вера Новая") == 2 and disk(reco, "m03", "summary.md") == text, cast()
    rehearse(reco, {"size": [1440, 900], "until": "Сегодня"}, page, *apart)
    assert list(cast().values()).count("Вера Новая") == 1 and len(cast()) == 2 and disk(reco, "m03", "summary.md") == text, cast()
    reco.quit()
    return "тема, имена, итоги и замена встречи записаны, возврат вернул файлы"


def search():
    reco = home("search")
    shot = rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"search": "ДОСВЕТК", "until": "совпадени"}, {"wait": 100, "read": True},
        {"search": "переезд офиса", "until": "ничего нет"}, {"press": "Сбросить поиск и фильтры", "until": "Еженедельная"},
        {"pick": ["Состояние", "Нужна помощь"], "gone": "Еженедельная"}, {"wait": 100, "read": True})
    text = words(shot[0])
    assert "4 встречи, 5 совпадений" in text and "Еженедельная" not in text, text
    text = words(shot[1])
    assert "Поставка торфяных" in text and "План посадок" not in text, text
    reco.quit()
    return "найдено без учёта регистра в темах и репликах, сброс возвращает список"


def heard(reco):
    """Отпечатки голосов у нескольких встреч. Насколько голоса похожи, задано числом: 1 — тот же самый."""
    def person(n):
        one = random.Random(n)
        return [one.gauss(0, 1) for _ in range(192)]

    def mix(a, b, close):
        size = lambda v: math.sqrt(sum(x * x for x in v))
        a = [x / size(a) for x in a]
        along = sum(x * y for x, y in zip(a, b))
        b = [y - along * x for x, y in zip(a, b)]
        return [close * x + math.sqrt(1 - close * close) * y / size(b) for x, y in zip(a, b)]

    def put(m, unnamed=(), **voices):
        folder = reco.home / "meetings" / reco.names[m]
        prints = {}
        for n, (v, seconds) in voices.items():
            most = max(map(abs, v))
            prints[n[1:]] = {"seconds": seconds, "v": "".join(f"{round(x / most * 127) & 255:02x}" for x in v)}
        write(folder / ".reco.json", {"prints": {"by": "ecapa-voxceleb", "voices": prints}})
        cast = json.loads((folder / "speakers.json").read_text("utf-8"))
        for n in unnamed:
            cast["voices"].pop(n, None)
        write(folder / "speakers.json", cast)

    # примесь у каждой встречи своя, иначе они похожи друг на друга сильнее, чем на человека
    marina, timur, lev, *noise = map(person, range(6))
    put("m03", v1=(marina, 60), v2=(timur, 60), v3=(lev, 40))
    put("m05", v1=(mix(marina, noise[0], .62), 30))  # похож, но не наверняка
    put("m08", unnamed=["1"], v1=(mix(marina, noise[1], .9), 30))
    put("m09", unnamed=["2"], v2=(mix(lev, noise[2], .9), 30))


def voices():
    """Имя по голосу, вопрос о похожем, «Послушать», имя сразу в двух встречах, реплики человека, раздел настроек."""
    reco = home("voices", dress=heard)
    m = reco.names
    reco.wait("voices.matched")
    look = lambda n: {"shot": str(SHOTS / f"l-{n}.png")} if SHOTS else {}
    cast = lambda k: disk(reco, k, "speakers.json")
    assert cast("m08")["voices"]["1"] == "Марина Осокина" and cast("m08")["sources"]["voices"] == {"1": "voice"}, cast("m08")
    assert not cast("m05")["voices"] and disk(reco, "m05", ".reco.json")["like"] == {"1": "Марина Осокина"}, "вопроса о похожем голосе нет"
    third = "Собеседник 3"
    shot = rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"},
        # фраза играет и сама останавливается, проигрыватель возвращается в начало
        {"press": f"Послушать голос: {third}", "wait": 1500, "read": True}, {"until": "0:00 из 52:07"},
        # в карточке та же кнопка, карточка при этом не закрывается
        {"press": f"Назвать собеседника: {third}", "until": "фраза 2 из 5"}, {"press": f"Послушать голос: {third}", "at": -1, "wait": 700, "read": True, **look("карточка")},
        {"press": f"Остановить: {third}", "at": -1, "until": "фраза 3 из 5"},
        {"press": "Лев Гречишников", "until": "Собеседник 3 теперь Лев Гречишников, и ещё в 1 другой встрече"})
    clock = [next(w for w in s["text"] if w.endswith("из 52:07")) for s in shot]
    assert all(not c.startswith("0:0") for c in clock) and "фраза 2 из 5" in words(shot[1]) and "Кто это?" in words(shot[1]), (clock, shot[1])
    assert cast("m09")["voices"] == {"1": "Софья Вербина", "2": "Лев Гречишников"} and cast("m09")["sources"]["voices"] == {"2": "voice"}, cast("m09")
    # возврат отменяет имя в обеих встречах
    rehearse(reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"},
             {"press": "Исправить имя: Лев Гречишников", "wait": 300}, {"fill": ["имя", "Лев Другой"], "wait": 300}, {"press": "Применить", "until": "и ещё в 1 другой встрече"},
             {"press": "Вернуть", "gone": "Лев Другой"})
    assert cast("m03")["voices"]["3"] == cast("m09")["voices"]["2"] == "Лев Гречишников", (cast("m03"), cast("m09"))
    # имя из другой встречи находится с первых букв, в том числе латинских
    shot = rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"},
        {"press": "Исправить имя: Лев Гречишников", "wait": 300}, {"fill": ["имя", "Verb"]}, {"until": "Софья Вербина", "wait": 300, "read": True, **look("поиск имени")},
        {"fill": ["имя", "Софья Вербина"], "until": "ещё один образец голоса"}, {"fill": ["имя", "верб"], "wait": 500},
        {"press": "Софья Вербина", "at": -1, "until": "теперь Софья Вербина"}, {"press": "Вернуть", "gone": "Софья Вербина"})
    assert "Глеб Ольховский" not in words(shot[0]), shot[0]["text"]
    assert cast("m03")["voices"]["3"] == cast("m09")["voices"]["2"] == "Лев Гречишников", (cast("m03"), cast("m09"))
    # имя по голосу подтверждается, вопрос отклоняется, возвращается и принимается
    rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m08']}", "until": "15 мин"},
        {"press": "Исправить имя: Марина Осокина", "until": "Имя поставлено по голосу", "wait": 300, **look("по голосу")}, {"press": "Верно", "until": "Имя подтверждено"},
        {"open": f"--meeting {m['m05']}", "until": "похоже, это Марина Осокина", "wait": 300, **look("вопрос")},
        {"press": "Нет", "gone": "похоже, это"}, {"until": "Больше не предложу"}, {"press": "Вернуть", "until": "похоже, это Марина Осокина"},
        {"press": "Да", "until": "теперь Марина Осокина"}, {"gone": "похоже, это"},
        # у голоса уже есть имя, а похож он на другого: карточка предлагает и его
        {"press": "Исправить имя: Марина Осокина", "wait": 300}, {"fill": ["Имя", "Вера Новая"], "wait": 300}, {"press": "Применить", "until": "теперь Вера Новая"},
        {"press": "Исправить имя: Вера Новая", "until": "Похож по голосу", "wait": 300, **look("похож на другого")}, {"press": "Марина Осокина", "until": "теперь Марина Осокина"})
    assert not cast("m08").get("sources", {}).get("voices") and cast("m05")["voices"] == {"1": "Марина Осокина"}, (cast("m08"), cast("m05"))
    # реплики одного человека
    shot = rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"search": "осок", "until": "Что говорит Марина Осокина", "wait": 200, "read": True, **look("поиск")},
        {"press": "Что говорит Марина Осокина", "until": "Говорит Марина Осокина"}, {"search": "СМЕН", "wait": 700, "read": True, **look("человек")},
        {"search": "подкормк", "until": "ничего нет", "read": True}, {"press": "Искать у всех", "at": 0, "gone": "Говорит Марина Осокина"},
        {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"}, {"press": "Исправить имя: Тимур Бережной", "wait": 300},
        {"press": "Все реплики этого человека", "until": "Говорит Тимур Бережной"})
    said = [s for k in m if (reco.home / "meetings" / m[k] / "speakers.json").exists() for s in disk(reco, k, "transcript.json")["segments"]
            if cast(k)["voices"].get(str(s.get("voice"))) == "Марина Осокина" and "смен" in s["text"].lower()]
    assert re.search(rf"^{len(said)} реплик", words(shot[1]), re.M), (len(said), shot[1]["text"])
    assert "Искал только в репликах: Марина Осокина." in words(shot[2]), shot[2]["text"]
    # настройки
    before = {k: disk(reco, k, ".reco.json") for k in ("m03", "m05", "m08", "m09")}
    rehearse(
        reco, {"size": [1240, 860], "open": "--settings voices", "until": "Тимур Бережной", "wait": 400, **look("настройки")},
        {"press": "Послушать голос: Марина Осокина", "wait": 1200}, {"press": "Остановить: Марина Осокина", "wait": 200},
        {"press": "Реплики: Марина Осокина", "until": "Нажми на реплику"}, {"press": "Забыть голос: Марина Осокина", "until": "Голос забыт"}, {"gone": "Марина Осокина"},
        {"press": "Вернуть", "until": "Нажми на реплику"}, {"press": "К списку голосов", "until": "Узнавать знакомые голоса"},
        {"press": "Узнавать знакомые голоса", "wait": 300}, {"press": "Разделять собеседников по голосам", "until": "Нужно разделение"}, first="--settings")
    assert {k: disk(reco, k, ".reco.json")["prints"] for k in before} == {k: v["prints"] for k, v in before.items()}, "возврат вернул не все отпечатки"
    assert reco.settings()["know"] is False and reco.settings()["voices"] is False, reco.settings()
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert "Осокина" not in log and "Гречишников" not in log, "в журнал попало имя"
    reco.quit()
    return "фразы играют и останавливаются, имя ушло в другую встречу и вернулось, вопрос, поиск по человеку, забыть и вернуть"


def person():
    """Страница человека: реплики по встречам, прослушивание одной, поиск, новое имя везде, объединение двоих и возврат."""
    def dress(reco):
        heard(reco)
        for track in ("mic", "call"):
            (reco.home / "meetings" / reco.names["m11"] / f"{track}.opus").unlink()

    reco = home("person", dress=dress)
    m = reco.names
    reco.wait("voices.matched")
    look = lambda n: {"shot": str(SHOTS / f"p-{n}.png")} if SHOTS else {}
    clock = lambda s: f"{s['start_ms'] // 60000}:{s['start_ms'] // 1000 % 60:02}"
    names = {k: folder for k, folder in m.items() if (reco.home / "meetings" / folder / "speakers.json").exists()}
    def files():
        """Имена, кто их поставил, и итоги: всё, что меняет новое имя."""
        out = {}
        for k, folder in names.items():
            cast, summary = disk(reco, k, "speakers.json"), reco.home / "meetings" / folder / "summary.md"
            out[k] = (cast["names"], cast["voices"], cast.get("sources", {}).get("voices", {}), summary.read_text("utf-8").strip() if summary.exists() else None)
        return out

    def spoken(name):
        """Реплики человека по файлам встреч."""
        said = {k: [s for s in disk(reco, k, "transcript.json")["segments"] if s["speaker"] != "me" and disk(reco, k, "speakers.json")["voices"].get(str(s.get("voice"))) == name] for k in names}
        return {k: v for k, v in said.items() if v}

    marina, timur = spoken("Марина Осокина"), spoken("Тимур Бережной")
    lines = sum(map(len, marina.values()))
    long = max(marina["m03"], key=lambda s: s["end_ms"] - s["start_ms"])
    short = min(marina["m03"], key=lambda s: s["end_ms"] - s["start_ms"])
    lasts = (short["end_ms"] - short["start_ms"]) / 1000
    word = "смен"
    fit = [s["text"] for v in marina.values() for s in v if word in s["text"].lower()]
    rest = [s["text"] for v in marina.values() for s in v if word not in s["text"].lower()]
    before = files()
    page = {"size": [1240, 860], "open": "--settings voices", "until": "Тимур Бережной", "wait": 300}
    shot = rehearse(
        reco, {**page, **look("список")}, {"press": "Реплики: Марина Осокина", "until": "Нажми на реплику", "wait": 400, "read": True, **look("страница")},
        # длинная реплика звучит, пока её не остановят, короткая замолкает сама
        {"press": f"Послушать: {clock(long)}, *", "wait": 2500, **look("звучит")}, {"press": f"Остановить: {clock(long)}, *", "wait": 200},
        {"press": f"Послушать: {clock(short)}, *", "wait": int(lasts * 1000) + 900}, {"press": f"Послушать: {clock(short)}, *", "wait": 200},
        # другая реплика занимает место прежней
        {"press": f"Послушать: {clock(long)}, *", "wait": 1800}, {"press": f"Остановить: {clock(long)}, *"},
        {"fill": ["Слова из реплик", word.upper()], "wait": 400, "read": True, **look("поиск")}, {"fill": ["Слова из реплик", "такого не говорили"], "until": "ничего нет"},
        # проверочный файл пустой: окно говорит об этом и не ждёт
        {"fill": ["Слова из реплик", marina["m06"][0]["text"][:40]], "wait": 300}, {"press": "Послушать: *", "until": "Звук этой встречи не открылся"},
        {"fill": ["Слова из реплик", marina["m11"][0]["text"][:40]], "until": "звук удалён", **look("звук удалён")},
        {"fill": ["Слова из реплик", ""], "wait": 400, "theme": "dark"}, {"until": "Нажми на реплику", "wait": 500, **look("тёмная")}, {"size": [600, 760], "wait": 500, "cut": True, **look("узкое")},
        {"size": [1240, 860], "wait": 300}, {"press": "Открыть встречу: Запуск*", "until": "0:00 из 52:07"}, first="--settings")
    head = f"{len(marina)} встреч"
    assert any(w.startswith(head) and f", {lines} реплик" in w for w in shot[0]["text"]), (len(marina), lines, shot[0]["text"][:12])
    assert fit and all(t in shot[1]["text"] for t in fit) and not any(t in shot[1]["text"] for t in rest), shot[1]["text"]
    assert not [c for c in shot[2]["cut"] if not c.startswith("многоточие")], shot[2]["cut"]
    played = [e["d"] for e in reco.events("window.replica")]
    assert len(played) == 5 and played[0] == {"folder": m["m03"], "line": played[0]["line"], "seconds": round((long["end_ms"] - long["start_ms"]) / 1000, 1)}, played

    # новое имя со страницы и возврат
    rename = lambda name: [{"press": "Исправить имя: Марина Осокина", "wait": 400}, {"fill": ["Имя", name], "wait": 300}]
    rehearse(reco, page, {"press": "Реплики: Марина Осокина", "until": "Нажми на реплику"}, *rename("  Марина   Новая "), {"wait": 100, **look("имя")}, {"press": "Применить", "until": "Марина Осокина теперь Марина Новая"},
             {"until": "Нажми на реплику", "wait": 300, **look("новое имя")}, first="--settings")
    assert spoken("Марина Новая") == marina and not spoken("Марина Осокина"), spoken("Марина Новая").keys()
    rehearse(reco, page, {"press": "Исправить имя: Марина Новая", "wait": 400}, {"fill": ["Имя", "Марина Осокина"], "wait": 300}, {"press": "Применить", "until": "теперь Марина Осокина"}, first="--settings")
    assert files() == before, "прежнее имя вернуло не всё"
    # имя из списка и «Вернуть»
    rehearse(reco, page, *rename("Марина Новая"), {"press": "Применить", "until": "теперь Марина Новая"}, {"press": "Вернуть", "until": "Марина Осокина"}, {"gone": "Марина Новая"}, first="--settings")
    assert files() == before, "«Вернуть» вернуло не всё"
    # два имени одного человека: предлагается с первых букв, объединяется и разделяется обратно
    rehearse(reco, page, *rename("бережн"), {"press": "Тимур Бережной", "at": -1, "until": "станут одним человеком", "wait": 200, **look("объединить")},
             {"press": "Объединить", "until": "Марина Осокина теперь Тимур Бережной"}, {"press": "Реплики: Тимур Бережной", "until": f", {lines + sum(map(len, timur.values()))} реплик"}, first="--settings")
    assert not spoken("Марина Осокина") and spoken("Тимур Бережной").keys() == marina.keys() | timur.keys(), spoken("Тимур Бережной").keys()
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert "window.person" in log and not any(n in log for n in ("Осокина", "Новая", "Бережной")), "в журнал попало имя"
    reco.quit()
    return f"{lines} реплик в {len(marina)} встречах, реплика звучит и сама замолкает, поиск, новое имя и возврат без следа, объединение"


def play():
    """Настоящий проигрыватель. Звук записи почти неслышный."""
    reco = home("play")
    m = reco.names
    shot = rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из 52:07"},
        {"press": "Слушать (Ctrl+Пробел)", "wait": 2600, "read": True}, {"press": "Скорость"}, {"press": "Скорость"}, {"press": "Скорость", "wait": 2000, "read": True},
        {"press": "Слушать (Ctrl+Пробел)", "wait": 300, "read": True}, {"wait": 700, "read": True}, {"press": "На 10 секунд назад", "wait": 200, "read": True})
    at = [next(int(w[2:4]) for w in s["text"] if w.startswith("0:") and w.endswith("из 52:07")) for s in shot]
    assert 1 <= at[0] <= 3 and 4 <= at[1] - at[0] + 1 <= 7 and 0 <= at[2] - at[1] <= 1 and at[2] == at[3] and at[4] == 0, f"время проигрывателя: {at}"
    assert "2×" in words(shot[1])
    reco.quit()
    return f"по секундам {at}: пуск, скорость 2×, пауза, шаг назад"


def bin_items(home_, delete=False):
    """Имена наших папок в корзине Windows. Удаляются только те, что пришли из папки этой проверки."""
    act = "Remove-Item -LiteralPath $_.Path -Recurse -Force" if delete else ""
    code = ("[Console]::OutputEncoding = [Text.Encoding]::UTF8; (New-Object -ComObject Shell.Application).Namespace(10).Items() | Where-Object { "
            f"$_.ExtendedProperty('System.Recycle.DeletedFrom') -eq '{home_ / 'meetings'}' }} | ForEach-Object {{ $_.Name; {act} }}")
    done = subprocess.run(["powershell", "-NoProfile", "-Command", code], capture_output=True, encoding="utf-8", check=True)
    return sorted(done.stdout.split("\n")[:-1])


def contents(folder):
    """Все файлы папки: по ним видно, что возврат ничего не потерял."""
    return {p.name: p.read_bytes() for p in folder.iterdir()}


def seconds(folder):
    """Длина дорожек, как её видит чужая программа. Разгон в начале дорожки ffprobe не вычитает."""
    ask, all_ = ["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0"], []
    for path in (folder / "mic.opus", folder / "call.opus"):
        head = path.read_bytes()[:200]
        skip = int.from_bytes(head[head.index(b"OpusHead") + 10:][:2], "little") / 48_000
        all_.append(float(subprocess.run([*ask, str(path)], capture_output=True, text=True, check=True).stdout) - skip)
    return all_


def split():
    """Одна запись становится двумя встречами: место и темы из календаря, возврат, корзина, новые итоги."""
    service = ThreadingHTTPServer(("127.0.0.1", 0), Service)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    reco = home("split", pair="glued", process=True, summary={"via": "ollama", "url": f"http://127.0.0.1:{service.server_port}/ok"})
    m, root = reco.names, reco.home / "meetings"
    whole = root / m["m21"]
    begun = datetime.fromisoformat(disk(reco, "m21", "meta.json")["started"])
    EVENTS[:] = [event(title, begun.timestamp() + at * 60, 30, people=[{"name": p, "me": False} for p in people]) for title, at, people in
                 (("Закупка семян на весну", 0, ["Рената Зимородова", "Марина Осокина"]), ("Набор сезонных смен", 30, ["Инга Сойкина", "Тимур Бережной"]))]
    before, was, files = contents(whole), sorted(p.name for p in root.iterdir()), disk(reco, "m21", "transcript.json")
    start = [{"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m21']}", "until": "0:00 из 59:07"}]
    ask = [{"press": "Ещё", "wait": 300}, {"press": "Разделить здесь…", "until": "Заканчивается так"}]
    shot = rehearse(
        reco, *start, *ask, {"wait": 100, "read": True}, {"press": "Раньше", "until": "до праздников"}, {"press": "Позже", "gone": "до праздников.»"},
        {"press": "Разделить", "until": "Теперь это две встречи, итоги готовятся"}, {"until": "0:00 из 31:08"}, {"press": "Вернуть", "until": "Всё как было"},
        {"until": "0:00 из 59:07"},
        # с реплики: своё место и своя тема
        {"context": "Тогда заказ отправляем", "wait": 300}, {"press": "Разделить здесь…", "until": "Заканчивается так"},
        {"fill": ["Тема второй", "Моя тема"]}, {"press": "Позже", "wait": 600, "read": True}, {"press": "Отмена", "wait": 300})
    text = words(shot[0])
    assert all(w in text for w in ("15:30–16:01, 31 мин", "16:01–16:29, 28 мин", "Марина Осокина: «Договорились", "Инга Сойкина: «Добрый день")), text
    assert "[Набор сезонных смен]" in text and "31:09" in text, text
    assert "[Моя тема]" in words(shot[1]) and "Рената Зимородова: «Да, раньше" not in words(shot[1]), words(shot[1])
    assert contents(whole) == before, "возврат изменил встречу"
    assert sorted(p.name for p in root.iterdir()) == was, "после возврата остались лишние папки"
    rehearse(reco, *start, *ask, {"press": "Разделить", "until": "Теперь это две встречи"}, {"wait": 9000})
    names = {p.name for p in root.iterdir()} - set(was)
    second = root / next(iter(names))
    assert len(names) == 1 and second.name.endswith("-1601"), names
    metas = [json.loads((d / "meta.json").read_text("utf-8")) for d in (whole, second)]
    assert [x["duration_seconds"] for x in metas] == [1868, 1678], metas
    assert [x["calendar"]["title"] for x in metas] == ["Закупка семян на весну", "Набор сезонных смен"], metas
    assert metas[1]["calendar"]["attendees"] == ["Инга Сойкина", "Тимур Бережной"], metas[1]
    long = [seconds(d) for d in (whole, second)]
    assert all(abs(a - 1868.5) < .02 and abs(b - 1678.5) < .02 for a, b in zip(*long)), long
    talks = [json.loads((d / "transcript.json").read_text("utf-8"))["segments"] for d in (whole, second)]
    assert [len(t) for t in talks] == [5, 4] and [s["text"] for t in talks for s in t] == [s["text"] for s in files["segments"]]
    assert talks[1][0]["start_ms"] == 500 and [s.get("voice") for s in talks[1]] == [1, 2, None, 1], talks[1]
    assert json.loads((second / "speakers.json").read_text("utf-8"))["voices"] == {"1": "Инга Сойкина", "2": "Тимур Бережной"}
    for d in (whole, second):
        end = time.monotonic() + 15
        while not (d / "summary.md").exists() and time.monotonic() < end:
            time.sleep(.2)
        assert "Обсудили выпуск" in (d / "summary.md").read_text("utf-8"), "итоги не написались заново"
    assert bin_items(reco.home, delete=True) == [f"{whole.name} до разделения"] and not (root / ".undo").exists()
    found = [e["ev"] for e in reco.events() if e["ev"] in ("meeting.split", "meeting.undone", "meeting.settled")]
    assert found == ["meeting.split", "meeting.undone", "meeting.split", "meeting.settled"], found
    EVENTS.clear()
    reco.quit()
    service.shutdown()
    return "место, темы и участники из календаря, возврат вернул те же файлы, итоги новые, прежняя запись в корзине"


def merge():
    """Две записи становятся одной встречей. Окно закрывается раньше, чем исчезло сообщение."""
    reco = home("merge", pair="torn", summary=None)
    m, root = reco.names, reco.home / "meetings"
    one, two = (root / m[k] for k in ("m21", "m22"))
    before, was = [contents(d) for d in (one, two)], sorted(p.name for p in root.iterdir())
    start = [{"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m22']}", "until": "0:00 из 15:07"}]
    ask = [{"press": "Ещё", "wait": 300}, {"press": "Объединить с предыдущей…", "until": "Получится"}]
    shot = rehearse(reco, *start, *ask, {"read": True}, {"press": "Объединить", "until": "Теперь это одна встреча"}, {"until": "0:00 из 31:0"},
                    {"press": "Вернуть", "until": "Всё как было"}, {"until": "0:00 из 15:07"})
    text = words(shot[0])
    assert "Получится 15:30–16:01, тема «Закупка семян на весну». Перерыв между записями, 2 мин, останется тишиной." in text, text
    assert "итоги обеих встреч сложатся" in text, text
    assert [contents(d) for d in (one, two)] == before and sorted(p.name for p in root.iterdir()) == was, "возврат изменил встречи"
    rehearse(reco, *start, *ask, {"press": "Объединить", "until": "Теперь это одна встреча"})
    reco.wait("meeting.settled")
    assert one.exists() and not two.exists() and not (root / ".undo").exists()
    meta, talk = (json.loads((one / n).read_text("utf-8")) for n in ("meta.json", "transcript.json"))
    assert meta["duration_seconds"] == 16 * 60 + 15 * 60 + 7, meta
    assert [s["start_ms"] // 1000 for s in talk["segments"]] == [6, 410, 780, 1290, 1795], talk
    assert json.loads((one / "speakers.json").read_text("utf-8"))["voices"] == {"1": "Рената Зимородова", "2": "Марина Осокина"}
    assert all(abs(s - 1867) < .1 for s in seconds(one)), seconds(one)
    text = (one / "summary.md").read_text("utf-8")
    assert "Обсудили запас семян" in text and "Договорились о сроке" in text, text
    assert bin_items(reco.home, delete=True) == [f"{d.name} до объединения" for d in (one, two)]
    reco.quit()
    return "перерыв остался тишиной, имена и итоги на месте, возврат вернул обе записи, прежние в корзине"


def trash():
    reco = home("trash")
    m, root = reco.names, reco.home / "meetings"
    # тема видна и в списке, поэтому по ней не понять, что встреча уже открылась: даём ей время
    rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m04']}", "wait": 700, "until": "Поставка торфяных"},
        {"press": "Ещё", "wait": 300}, {"press": "Удалить в корзину", "gone": "Поставка торфяных"}, {"until": "Встреча в корзине Windows"},
        {"press": "Вернуть", "until": "Поставка торфяных"})
    assert (root / m["m04"]).exists(), "возврат не помог: папки нет"
    rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m18']}", "wait": 700, "until": "Выбор подрядчика"},
        {"press": "Ещё", "wait": 300}, {"press": "Удалить в корзину", "gone": "Выбор подрядчика"}, {"wait": 8000})
    assert not (root / m["m18"]).exists() and (root / m["m04"]).exists(), "встреча не удалилась"
    assert bin_items(reco.home, delete=True) == [m["m18"]], "в корзине Windows встречи нет"
    reco.quit()
    return "«Вернуть» оставляет встречу на месте, без него через 7 с она в корзине Windows"


def export():
    reco = home("export")
    m = reco.names
    rehearse(
        reco, {"size": [1440, 900], "until": "Сегодня"}, {"open": f"--meeting {m['m05']}", "until": "26 мин"},
        {"press": "Копировать итоги", "until": "Итоги скопированы"}, {"press": "Ещё", "wait": 300}, {"press": "Экспорт…", "until": "Экспорт: 1 встреча"},
        {"press": "Звук, две дорожки"}, {"press": "Сохранить", "until": "в «Загрузки»"})
    files = sorted(p.name.removeprefix(m["m05"]).strip() for p in (reco.home / "загрузки").iterdir())
    assert len(files) == 3 and sum(f.endswith(".opus") for f in files) == 2, files
    text = next((reco.home / "загрузки").glob("*.md")).read_text("utf-8")
    assert "## Решения" in text and "Я" in text and "## Решения" in (reco.home / "буфер.txt").read_text("utf-8")
    reco.quit()
    return f"итоги в буфере, файлы: {', '.join(files)}"


def settings():
    """Каждая настройка доходит до settings.json и до трея."""
    reco = home("settings", process=True)
    rehearse(
        reco, {"size": [1240, 860], "until": "Peregovorka", "gone": "Reco не запущен"},
        {"open": "--settings apps", "until": "Peregovorka"}, {"press": "Peregovorka"}, {"fill": ["секунд", "45"]}, {"wait": 200},
        {"open": "--settings sound", "until": "Качество"}, {"pick": ["Качество", "Высокое"], "wait": 200},
        {"open": "--settings text", "until": "GigaAM v4"}, {"press": "Расшифровывать после созвона", "wait": 200}, {"fill": ["Как подписать", "Мира"]}, {"focus": "Скачать"}, {"wait": 200},
        {"open": "--settings voices", "until": "Пока никого"}, {"press": "Разделять собеседников по голосам", "until": "Нужно разделение"},
        {"open": "--settings summary", "until": "Готовит итоги каждой встречи"}, {"seen": "Готовит итоги каждой встречи"},
        # перерисовка раздела не уводит страницу к началу
        {"press": "Изменить", "until": "Свернуть"}, {"wait": 400, "seen": "Что писать в каждом разделе"}, {"fill": ["Решения", "Только главное."]},
        {"press": "Сохранить", "until": "Шаблон сохранён"},
        {"open": "--settings keep", "until": "Хранить всегда"}, {"press": "Хранить всегда", "wait": 200},
        {"open": "--settings hooks", "until": "Добавить хук"}, {"press": "Добавить хук…", "until": "Новый хук"}, {"fill": ["Команда", "cmd /c echo {session}"]},
        {"press": "Добавить", "until": "cmd /c echo"}, {"press": "Проверить…", "until": "На какой встрече"}, {"press": "Запустить", "until": "Хук сработал"},
        {"press": "Понятно"},
        {"open": "--settings updates", "until": "без установщика"}, {"press": "Скачивать обновления сами", "wait": 200},
        {"pick": ["Проверять обновления", "Раз в неделю"], "wait": 200}, first="--settings")
    s = reco.settings()
    want = {"apps": ["pereklichka.exe"], "min_seconds": 45, "quality": "high", "voices": False, "process": False, "user_name": "Мира",
            "keep_audio_days": None, "update_auto": False, "update_every": "week", "hooks": [{"event": "summary.ready", "run": "cmd /c echo {session}"}]}
    assert {k: s.get(k, "нет") for k in want} == want, s
    assert "## Решения\nТолько главное." in s["summary_template"], s["summary_template"]
    reco.quit()
    return f"сохранено {len(want) + 1} настроек, хук проверен из окна"


def choosing():
    """Модель и уровень рассуждений выбираются из списка сервиса, без списка модель можно вписать."""
    service = ThreadingHTTPServer(("127.0.0.1", 0), Service)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    url = f"http://127.0.0.1:{service.server_port}"
    reco = home("choosing", summary={"via": "openai", "url": f"{url}/ok"}, summary_backup={"via": "ollama", "url": f"{url}/ok", "model": "старая"})
    seen = []

    def go(*steps):
        rehearse(reco, *steps, first="--settings summary")
        seen.append({k: {p: v for p, v in reco.settings()[k].items() if v and p in ("model", "effort")} for k in ("summary", "summary_backup")})
    go({"size": [1240, 860], "until": "Выбери модель"}, {"until": "старая, в списке нет"},
       {"pick": ["Основной: модель", "beta"], "until": "Как решит сервис"}, {"press": "Основной: рассуждения: высокий", "until": "Высокий"}, {"wait": 300},
       {"pick": ["Запасной: модель", "думает"], "until": "Без рассуждений, по умолчанию"}, {"press": "Запасной: рассуждения: с рассуждениями", "until": "С рассуждениями"}, {"wait": 300},
       {"press": "Проверить: основной", "until": "Отвечает,"})
    asked = [b for _, path, b, _ in Service.asked if path == "chat/completions"][-1]
    assert (asked["model"], asked.get("reasoning_effort")) == ("beta", "high"), asked
    # у «Альфы» нет высокого уровня, у простой модели нет никаких
    go({"until": "Высокий"}, {"pick": ["Основной: модель", "Альфа"], "until": "Максимальный, по умолчанию"},
       {"pick": ["Запасной: модель", "просто"], "gone": "С рассуждениями"})
    reco.quit()
    reco.save({**reco.settings(), "summary": {"via": "openai", "url": f"{url}/down"}})
    reco.start()
    go({"until": "Список моделей не получен"}, {"fill": ["Основной: модель", "своя"]}, {"focus": "Повторить"}, {"wait": 400})
    want = [{"summary": {"model": "beta", "effort": "high"}, "summary_backup": {"model": "думает:8b", "effort": "on"}},
            {"summary": {"model": "alpha"}, "summary_backup": {"model": "просто:1b"}},
            {"summary": {"model": "своя"}, "summary_backup": {"model": "просто:1b"}}]
    assert seen == want, seen
    reco.quit()
    service.shutdown()
    return "модель и уровень из списка дошли до запроса, лишний уровень сброшен, без списка модель вписана"


EVENTS = []


def wincal(q):
    """Поддельный WinCal: календари есть, событий обычно не даёт, чтобы встречи макета остались как были."""
    if q["get"] == "events" and EVENTS:
        return {"events": EVENTS, "missing": []}
    if q["get"] != "calendars":
        return {"error": "WinCal ещё читает календари"}
    lists = [("work", "Работа", "Exchange", 14), ("home", "Семья", "iCloud", 3), ("rest", "Праздники", "iCloud", 0)]
    return {"calendars": [dict(zip(("id", "name", "group", "week"), c)) for c in lists], "updated": int(time.time() * 1000), "missing": []}


def calendars():
    reco = home("calendars")
    shot = rehearse(
        reco, {"size": [1240, 860], "wait": 300}, {"open": "--settings calendar", "until": "3 календаря"}, {"read": True},
        {"press": "Семья", "wait": 500}, first="--settings")
    assert "Exchange, 14 событий на этой неделе" in words(shot[0]) and reco.settings()["calendars"] == ["work", "rest"], reco.settings()
    rehearse(reco, {"open": "--settings calendar", "until": "3 календаря"}, {"press": "Семья", "wait": 500}, first="--settings")
    assert reco.settings().get("calendars") is None, "отмечены все: новые календари тоже должны подходить"
    rehearse(reco, {"open": "--settings calendar", "until": "3 календаря"}, {"press": "Брать тему и участников из WinCal", "gone": "Семья"}, first="--settings")
    assert reco.settings()["calendar"] is False
    reco.quit()
    return "список со счётчиком, выбор одного, возврат ко всем, выключение"


def setup():
    reco = home("setup")
    rehearse(
        reco, {"size": [1100, 760], "until": "Какие программы записывать"}, {"press": "Peregovorka", "wait": 100}, {"press": "Далее", "until": "Чем расшифровывать"},
        {"press": "Назад", "until": "Какие программы"}, first="--setup")
    assert reco.settings()["apps"] == ["pereklichka.exe"] and not reco.settings().get("setup_done"), reco.settings()
    if not list(MODELS.glob("*.gguf")):
        reco.quit()
        return "первые два шага, дальше нужны модели: RECO_MODELS"
    models(reco.home)
    rehearse(
        reco, {"until": "Какие программы записывать"}, {"press": "Далее", "until": "Чем расшифровывать"}, {"press": "Далее", "until": "Шаг 3 из 4"},
        {"press": "Без итогов", "wait": 200}, {"press": "Далее", "until": "WinCal подключён, 3 календаря"},
        {"press": "Готово", "until": "Reco готов"}, {"press": "Открыть записи", "until": "Сегодня"}, first="--setup")
    s = reco.settings()
    assert s["setup_done"] and s["summary"] is None and not reco.events("model.started"), s
    reco.quit()
    return "все шаги вперёд и назад, выбор сохранён, готовые модели не скачиваются заново"


def panel():
    """Созвон в панели: таймер, пауза, стоп, «Не записывать до…»."""
    exe = app("panel")
    reco = home("panel", apps=[exe.name])
    talk = call(exe, 14)
    shot = rehearse(
        reco, {"until": "Стоп"}, {"wait": 1500, "read": True, **({"shot": str(SHOTS / "f2-запись.png")} if SHOTS else {})}, {"press": "Пауза", "until": "на паузе"},
        {"press": "Продолжить", "gone": "на паузе"}, {"press": "Стоп", "gone": "Микрофон"}, {"until": "Последние встречи"},
        first="--panel 1500,1000")
    talk.wait()
    assert "Звонок" in words(shot[0]) and "0:0" in words(shot[0]), shot[0]["text"]
    assert len(reco.saved()) == len(reco.names) + 1, "запись не сохранилась"
    rehearse(reco, {"until": "Жду созвон"}, {"press": "Не записывать до…", "wait": 300}, {"press": "До конца дня", "until": "Не записываю до"},
             {"press": "Включить запись сейчас", "until": "Жду созвон"}, first="--panel 1500,1000")
    reco.quit()
    return "таймер и дорожки видны, пауза, стоп и тишина до конца дня работают"


def live():
    """Живой текст в панели: включить посреди созвона, лента, облачка, шестерёнка ведёт в настройки, каждая настройка сохраняется."""
    exe = app("live")
    look = lambda n: {"shot": str(SHOTS / f"m-{n}.png")} if SHOTS else {}
    reco = home("live", apps=[exe.name], dress=lambda reco: models(reco.home))
    tracks()
    path, length = speech.speech()
    talk = call(exe, length + 12, "--voice", path, "--voice-at", int(time.time() * 1000) + 6_000)
    shot = rehearse(
        reco, {"until": "Стоп"}, {"until": "Последние встречи", "wait": 300, "read": True, **look("1-выключен")},
        {"press": "Живой текст", "until": "Собеседники"}, {"gone": "Последние встречи"}, {"wait": 9000, "read": True, "cut": True, **look("2-лента")},
        {"theme": "dark", "wait": 700, **look("3-тёмная")}, {"press": "Облачка над виджетом", "wait": 500},
        {"press": "Настроить облачка", "until": "только пока идёт созвон"}, {"wait": 300, **look("4-облачка выключены")},
        {"press": "Облачка над виджетом", "until": "Как ведут себя облачка"}, {"size": [1240, 900], "theme": "light", "wait": 600, "cut": True, **look("5-настройки")},
        {"pick": ["Скорость печати", "Быстро"], "wait": 200}, {"pick": ["Облачко держится", "Пока"], "wait": 200}, {"pick": ["Сколько облачков сразу", "Пять"], "wait": 200},
        {"pick": ["Чьи слова показывать", "Всех"], "wait": 200}, {"pick": ["Буквы", "Крупные"], "wait": 200},
        {"pick": ["Текст появляется", "Готовым"], "gone": "Скорость печати"}, {"size": [560, 760], "wait": 500, "cut": True, **look("6-узкие")}, first="--panel 1500,1000")
    want = {"show": "full", "speed": 70, "keep": 0, "count": 5, "whose": "all", "size": 22, "plate": 85}
    s = reco.settings()
    assert (s["live"], s["bubbles"], s["bubble_look"]) == (True, True, want), s
    assert "Около 290 МБ памяти" in words(shot[0]) and "Скажи" not in words(shot[0]), shot[0]["text"]
    feed = words(shot[1])
    assert "тест" in feed and "Около 290" not in feed and "Последние встречи" not in feed, feed
    assert not [c for s in shot for c in s.get("cut", []) if "Собеседник" in c or "облач" in c.lower()], [s.get("cut") for s in shot]
    rehearse(reco, {"size": [1240, 860], "open": "--settings live", "until": "Вернуть исходные"}, {"press": "Вернуть исходные", "until": "Скорость печати"}, first="--settings")
    assert reco.settings().get("bubble_look") is None, reco.settings()
    talk.kill()
    reco.quit()
    speech.no_words(reco)
    return "лента идёт за речью, выключатели и все настройки облачков сохраняются, возврат к исходным работает"


def closing(name, first):
    """Созвон закончился: отсчёт идёт на глазах, время записи стоит, в конце запись закрывается сама."""
    exe = app(name)
    reco = home(name, apps=[exe.name], tail_seconds=9)
    talk = call(exe, 26, "--leave", 5)
    reco.wait("call.started")
    (fresh,) = {p.name for p in (reco.home / "meetings").iterdir() if not p.name.startswith(".")} - set(reco.names.values())
    before = [] if "panel" in first else [{"size": [1440, 900], "until": "Пишется"}, {"open": f"--meeting {fresh}", "until": "Расшифровка начнётся после созвона"}]
    look = {"shot": str(SHOTS / f"k-{name}.png")} if SHOTS else {}
    one, two = [words(s) for s in rehearse(reco, *before, {"until": "Созвон закончился", "wait": 300, "read": True, **look}, {"wait": 2000, "read": True},
                                           {"gone": "Созвон закончился"}, first=first)]
    left = [[int(n) for n in re.findall(r"Закрою (?:запись )?через (\d+) с", t)] for t in (one, two)]
    assert left[0] and max(left[0]) - min(left[0]) <= 1 and 1 <= left[0][0] - left[1][0] <= 3, left
    clock = [re.search(r"^0:0\d$", t, re.M)[0] for t in (one, two)]
    assert clock[0] == clock[1], clock
    assert "Пишется" not in one, one
    end = reco.wait("call.ended")
    assert end["reason"] == "call-ended", end
    talk.kill()
    reco.quit()
    return f"{left[0]} и через 2 с {left[1]}, время записи стоит на {clock[0]}", one


def waiting():
    """Встреча без расшифровки говорит, чего ждёт: во время созвона Reco не расшифровывает. Моделей нет, поэтому ждёт она и после."""
    exe = app("waiting")
    reco = home("waiting", apps=[exe.name], process=True, know=False, summary=None)
    calls = []
    later = threading.Timer(4, lambda: calls.append(call(exe, 6)))
    later.start()
    look = {"shot": str(SHOTS / "l1-ждёт-созвона.png")} if SHOTS else {}
    before, during, after = [words(s) for s in rehearse(
        reco, {"size": [1440, 900], "open": f"--meeting {reco.names['m02']}", "until": "Ждёт расшифровки", "read": True},
        {"until": "Начну после созвона", "wait": 1200, "read": True, **look},
        {"gone": "Начну после созвона"}, {"until": "Ждёт расшифровки", "wait": 1200, "read": True})]
    idle, busy = "Ждёт расшифровки", "Начну после созвона"
    assert before.count(idle) >= 2 and busy not in before, before  # строка списка и открытая встреча
    assert during.count(busy) == before.count(idle) and idle not in during, during
    assert after.count(idle) >= before.count(idle) and busy not in after, after
    later.join()
    calls[0].kill()
    reco.quit()
    return f"подпись сменилась в {during.count(busy)} местах и вернулась"


def closing_panel():
    said, seen = closing("closing-panel", "--panel 1500,1000")
    assert "Микрофон" not in seen and "Стоп" in seen and "Не сохранять эту встречу" in seen, seen
    return said


def closing_window():
    said, seen = closing("closing-window", "--main")
    assert len(re.findall(r"Закрою через", seen)) == 2, seen  # строка списка и подпись у дорожек
    return said


def single():
    """Второй запуск отдаёт просьбу первому и закрывается. Заодно память и скорость."""
    reco = home("single")
    script = reco.home / "один.json"
    write(script, [{"size": [1440, 900], "until": "Сегодня"}, {"until": "Договор на вывоз зелёных отходов: сроки, штрафы и порядок взвешивания"}, {"until": "Рената Зимородова"},
                   {"wait": 2500}])
    first = subprocess.Popen([UI, "--main", "--home", str(reco.home), "--script", str(script)])
    time.sleep(2)
    begun = time.monotonic()
    second = subprocess.run([UI, "--meeting", reco.names["m10"], "--home", str(reco.home)], timeout=10)
    passed = time.monotonic() - begun
    time.sleep(1)
    info = subprocess.run(["powershell", "-NoProfile", "-Command", f"$p = Get-Process -Id {first.pid}; [int]($p.WorkingSet64/1MB); [int]($p.PrivateMemorySize64/1MB)"],
                          capture_output=True, text=True, check=True).stdout.split()
    assert first.wait(30) == 0 and reco.events("window.closed"), f"окно закрылось с кодом {first.returncode}"
    log = json.loads(pathlib.Path(str(script) + ".done").read_text("utf-8"))
    assert second.returncode == 0 and not [s for s in log if "error" in s], log
    ms = [e["d"]["ms"] for e in reco.events("window.opened")]
    assert len(ms) == 1, "второе окно открылось само"
    healthy(reco)
    found = analyze.analyze(reco.home, datetime.now().astimezone() - timedelta(hours=1), tests=True)[2]
    assert not [text for _, _, text, _ in found if "окн" in text], found
    assert int(info[0]) < 150, f"окно занимает {info[0]} МБ"
    reco.quit()
    return f"открылось за {ms[0]} мс, просьба передана за {passed * 1000:.0f} мс, {info[0]} МБ в ОЗУ, {info[1]} МБ выделено"


def tray():
    """Весь путь от щелчка: значок открывает панель, пункт меню открывает окно в том же процессе."""
    reco = home("tray")
    reco.quit()
    script = reco.home / "из трея.json"
    write(script, [{"until": "Последние встречи"}, {"until": "Расчёт доставки ошибается"}])
    reco.env = {"RECO_UI_SCRIPT": str(script)}
    reco.start()
    done = pathlib.Path(str(script) + ".done")
    try:
        reco.message(0x8001, 900 << 16 | 1400, 0x400)  # щелчок по значку в точке 1400, 900
        reco.wait("window.opened", 20)
        time.sleep(1)
        reco.send("Все записи")
        end = time.monotonic() + 30
        while not done.exists() and time.monotonic() < end:
            time.sleep(.1)
        reco.wait("window.closed", 15)
    finally:
        sweep(reco)
    log = json.loads(done.read_text("utf-8"))
    assert not [s["error"] for s in log if "error" in s], log
    healthy(reco)
    kinds = [e["d"].get("what") for e in reco.events("window.opened")]
    assert kinds == ["panel"], f"окно открылось вторым процессом: {kinds}"
    reco.quit()
    return f"щелчок по значку и пункт меню открыли: {', '.join(map(str, kinds))}"


def naming():
    """Правка имени с виджета: щелчок открывает её, выбор меняет имя в записи, «Вернуть» возвращает."""
    exe, now, name = app("naming"), time.time(), "reco-naming-" + WORK.name
    events = [event("Планёрка", now - 60, people=[]), event("Ретро", now - 30), event("Обзор", now + 3600)]
    answers = {"on": True}
    Calendar(lambda q: {"events": events, "missing": []} if answers["on"] else {"error": "WinCal ещё читает календари"}, name)
    reco = Reco("naming", [exe], start=False, summary=None)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    talk = call(exe, 60)
    atexit.register(talk.kill)  # упавшая проверка не оставляет за собой созвон
    reco.start()
    folder = reco.wait("call.started")["folder"]
    reco.wait("widget.shown")
    at = f"--name {folder},100,100,376,40"
    look = lambda n: {"shot": str(SHOTS / f"m{n}.png")} if SHOTS else {}  # noqa: E731

    # весь путь от щелчка по имени на виджете
    script = reco.home / "с виджета.json"
    write(script, [{"until": "Сейчас в календаре", "wait": 300, "read": True}, {"press": "Ретро, *", "until": "Имя и участники взяты из календаря"}])
    reco.quit()
    reco.env["RECO_UI_SCRIPT"] = str(script)
    reco.start()
    folder = reco.wait("call.started", count=2)["folder"]
    at = f"--name {folder},100,100,376,40"
    reco.wait("widget.shown", count=2)
    looks(reco, "rec")
    dpi = user32.GetDpiForWindow(ctypes.c_void_p(widget(reco))) / 96
    spot = int(20 * dpi) << 16 | int(90 * dpi)
    for message in 0x201, 0x202:
        user32.PostMessageW(ctypes.c_void_p(widget(reco)), message, ctypes.c_size_t(0), ctypes.c_ssize_t(spot))
    try:
        named(reco, "Ретро", 20)
        reco.wait("window.closed", 15)
    finally:
        sweep(reco)
    log = json.loads(pathlib.Path(str(script) + ".done").read_text("utf-8"))
    seen = "\n".join(log[0]["text"])
    assert not [s for s in log if "error" in s] and seen.index("Ретро") < seen.index("Рядом по времени") < seen.index("Обзор"), log
    assert "до " in seen and "Лесная" in seen, seen

    rehearse(reco, {"until": "Сейчас в календаре", **look(1)}, {"fill": ["Имя встречи", "  Своё   имя "]}, {"press": "Готово", "until": "Имя сохранено", **look(2)}, first=at)
    named(reco, "Своё имя")
    rehearse(reco, {"until": "[Своё имя]"}, {"press": "Этой встречи нет в календаре", "until": "больше не связана"}, {"press": "Вернуть"}, first=at)
    named(reco, "Своё имя")
    rehearse(reco, {"until": "[Своё имя]"}, {"fill": ["Имя встречи", ""]}, {"press": "Готово", "until": "Имя снова из календаря"}, first=at)
    named(reco, "Ретро")
    # запись закрылась, пока имя набирают: набранное на месте и попадает в готовую встречу
    answers["on"] = False
    script = [{"until": "WinCal не ответил"}, {"theme": "dark"}, {"fill": ["Имя встречи", "Итог года"]}, {"until": "Запись закрыта", "read": True, **look(3)},
              {"press": "Готово", "until": "Имя сохранено"}]
    stop = threading.Timer(3, lambda: reco.send("Остановить запись"))
    stop.start()
    (late,) = rehearse(reco, *script, first=at)
    talk.kill()
    assert "[Итог года]" in words(late), late
    meta = json.loads((reco.home / "meetings" / folder / "meta.json").read_text("utf-8"))
    assert (meta["title"], meta["calendar"]["event_title"]) == ("Итог года", "Ретро"), meta
    reco.quit()
    return "щелчок по имени открыл правку; встреча, своё имя, «нет в календаре» и «Вернуть» работают; закрытие записи набранное не теряет"


CHECKS = {"имя с виджета": naming, "поиск": search, "проигрыватель": play, "настройки": settings, "выбор модели": choosing, "первая настройка": setup, "календари": calendars,
          "из трея": tray, "отсчёт в панели": closing_panel, "отсчёт в окне": closing_window, "ждёт созвона": waiting}
# меню закрывается, когда вперёд выходит другое окно, а окна проверок делают это сами: эти идут по одному
MENUS = {"правки": edits, "корзина": trash, "экспорт": export, "голоса": voices, "страница человека": person, "панель": panel, "живой текст": live, "разделить": split, "объединить": merge}
# память и скорость меряем без соседей
ALONE = {"одно окно": single}


def shots(name, *steps, first="--main", with_models=False, pair=None, **settings):
    """Экраны для глаз, без проверок."""
    reco = home(name, pair=pair, **settings)
    if with_models:
        models(reco.home)
    ready = []
    for step in steps:
        step = {k: v.format(**reco.names) if isinstance(v, str) else v for k, v in step.items()}
        if "shot" in step:
            step["shot"] = str(SHOTS / f"{step['shot']}.png")
        ready.append({"wait": 350, **step})
    rehearse(reco, *ready, first=first)
    reco.quit()
    return f"{sum('shot' in s for s in steps)} снимков"


def look_call():
    exe = app("look")
    talk = call(exe, 14)
    done = shots("look-call", {"size": [1440, 900], "until": "Пишется", "wait": 5000, "shot": "h1-запись"}, {"theme": "dark", "shot": "h2-запись"}, apps=[exe.name])
    talk.kill()
    return done


def look_panel():
    exe = app("look-panel")
    talk = call(exe, 14)
    done = shots("look-panel-call", {"until": "Стоп", "wait": 3000, "shot": "f2-запись"}, {"press": "Пауза", "wait": 700, "shot": "f4-пауза"},
                 {"theme": "dark", "wait": 300, "shot": "f5-тёмная"}, first="--panel 1500,1000", apps=[exe.name])
    talk.kill()
    return done


def look_setup():
    if not list(MODELS.glob("*.gguf")):
        return "нужны модели: RECO_MODELS"
    return shots("look-setup-2", {"size": [1100, 760], "wait": 900}, {"press": "Далее", "wait": 700}, {"press": "Далее", "wait": 700, "shot": "e3"},
                 {"press": "Пропустить", "wait": 900, "shot": "e4"}, {"press": "Готово", "wait": 900, "shot": "e5"}, first="--setup", with_models=True)


WIDE = {"size": [1440, 900], "until": "Сегодня"}
LOOK = {
    "записи": lambda: shots(
        "look-list", {**WIDE, "wait": 600, "shot": "a1"}, {"theme": "dark", "shot": "a2"}, {"theme": "light"},
        {"open": "--meeting {m04}", "shot": "a3-лимит"}, {"open": "--meeting {m07}", "shot": "a4-без-звука"},
        {"open": "--meeting {m02}", "wait": 700, "shot": "a5-ждёт"}, {"open": "--meeting {m20}", "shot": "a6-не-разделены"},
        {"open": "--meeting {m18}", "shot": "a7-звук-удалён"}, {"search": "досветк", "wait": 700, "shot": "a8-поиск"},
        {"search": "переезд офиса", "wait": 700, "shot": "a9-пусто"}, {"search": "", "open": "--meeting {m03}"},
        {"press": "Ещё", "shot": "a10-меню"}),
    "узкое": lambda: shots(
        "look-narrow", {"size": [1080, 760], "until": "Сегодня", "wait": 600, "shot": "b1-среднее"},
        {"size": [560, 760], "wait": 500, "shot": "b2-узкое"}, {"open": "--meeting {m03}", "shot": "b3-узкая-встреча"},
        {"press": "Расшифровка", "shot": "b4-узкая-расшифровка"}, {"theme": "dark", "shot": "b5"}),
    "настройки": lambda: shots(
        "look-settings", *({"size": [1240, 860], "open": f"--settings {s}", "wait": 900, "shot": f"c{i}-{s}"} for i, s in
                           enumerate(["apps", "sound", "text", "summary", "voices", "calendar", "keep", "hooks", "updates"], 1)),
        {"open": "--settings summary", "press": "Изменить", "shot": "c10-шаблон"}, {"theme": "dark", "open": "--settings apps", "wait": 700, "shot": "c11"},
        {"theme": "light", "size": [600, 760]}, {"open": "--settings summary", "wait": 700, "seen": "Готовит итоги каждой встречи", "shot": "d1-узкие"}, {"open": "--settings keep", "wait": 700, "shot": "d2-узкие"},
        hooks=[{"event": "summary.ready", "run": "python send.py {session}"}]),
    "первая настройка": lambda: shots(
        "look-setup", {"size": [1100, 760], "wait": 900, "shot": "e1"}, {"press": "Далее", "wait": 700, "shot": "e2"}, first="--setup"),
    "вторая половина настройки": look_setup,
    "диалоги": lambda: shots(
        "look-dialogs", WIDE, {"open": "--meeting {m03}"}, {"press": "Назвать собеседника: Собеседник 3", "shot": "g1-имя"}, {"press": "Лев Гречишников", "shot": "g2-тост"},
        {"press": "Повторить этап с другой моделью", "wait": 700, "shot": "g3-повтор"}, {"press": "Отмена"}, {"press": "Ещё"},
        {"press": "Экспорт…", "wait": 700, "shot": "g4-экспорт"}, {"press": "Отмена"}, {"press": "Изменить итоги", "shot": "g5-правка"},
        {"press": "Отменить"}, {"press": "Изменить тему", "shot": "g6-тема"},
        # после съёмки WinUI падает при закрытии окна, если в поле остался выделенный текст
        {"focus": "Настройки"}),
    "разделить": lambda: shots(
        "look-split", WIDE, {"open": "--meeting {m21}"}, {"press": "Ещё", "shot": "i1-меню"}, {"press": "Разделить здесь…", "wait": 900, "shot": "i2-разделить"},
        {"theme": "dark", "shot": "i3-тёмная"}, {"press": "Разделить", "wait": 900, "shot": "i4-готово"}, {"press": "Вернуть", "wait": 900}, {"theme": "light"},
        {"context": "Тогда заказ", "shot": "i5-реплика"}, {"press": "Разделить здесь…", "wait": 700}, {"size": [560, 760], "wait": 500, "shot": "i6-узкое"}, pair="glued"),
    "объединить": lambda: shots(
        "look-merge", WIDE, {"open": "--meeting {m22}"}, {"press": "Ещё", "shot": "j1-меню"}, {"press": "Объединить с предыдущей…", "wait": 900, "shot": "j2-объединить"},
        {"theme": "dark", "shot": "j3-тёмная"}, {"press": "Объединить", "wait": 900, "shot": "j4-готово"}, {"press": "Вернуть", "wait": 900}, pair="torn"),
    "правки": edits,
    "голоса": voices,
    "страница человека": person,
    "запись": look_call,
    "ждёт созвона": waiting,
    "панель": lambda: shots(
        "look-panel", {"wait": 900, "shot": "f1-ждёт"}, {"press": "Не записывать до…", "wait": 300}, {"press": "До конца дня", "wait": 700, "shot": "f3-тишина"},
        first="--panel 1500,1000"),
    "панель записи": look_panel,
    "живой текст": live,
    "имя с виджета": naming,
}


if __name__ == "__main__":
    Calendar(wincal)
    if "--shots" in sys.argv:
        at = sys.argv.index("--shots")
        SHOTS = pathlib.Path(sys.argv[at + 1]).absolute()
        SHOTS.mkdir(parents=True, exist_ok=True)
        del sys.argv[at:at + 2]
        run({k: v for k, v in LOOK.items() if not sys.argv[1:] or k in sys.argv[1:]})
        sys.exit()
    chosen = [{k: v for k, v in stage.items() if not sys.argv[1:] or k in sys.argv[1:]} for stage in (CHECKS, *({k: v} for k, v in MENUS.items()), ALONE)]
    run(*[stage for stage in chosen if stage])
