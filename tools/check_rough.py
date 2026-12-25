"""Грубые поломки обработки: мусор вместо итогов, тишина вместо речи, битая модель, зависший хук, странный календарь.

    python tools/build.py build --release && python tools/check_rough.py [СЦЕНАРИЙ…]

Около минуты, звук не играет и микрофон не открывается. Модели — как у check_processing.py.
"""
import json
import os
import subprocess
import sys
import threading
import time
from datetime import datetime
from http.server import ThreadingHTTPServer

import numpy as np

import check_processing as processing
from check_capture import RATE, WORK, run
from check_processing import MODELS, SUMMARY, Service, close, heard, meeting, prepare
from check_tray import Calendar, ask, event

WORDS = "Проверка связи, Аметистовая улитка."


class Server(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        # помощника убивают посреди ответа, и писать уже некому
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)


class Rough(Service):
    """Сервисы, которые отвечают не то. Первая часть адреса говорит, что именно."""

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        mode, path = self.path.strip("/").split("/", 1)
        self.asked.append((mode, path, body, dict(self.headers)))
        said = lambda text: self.reply(200, {"choices": [{"finish_reason": "stop", "message": {"content": text}}]})
        if mode == "hangup":
            self.send_response(200)
            self.send_header("content-length", "100000")
            self.end_headers()
            self.wfile.write(b'{"choices": [')
            self.close_connection = True
        elif mode == "page":
            self.send_response(200)
            self.end_headers()
            self.wfile.write("<html>Войдите в сеть гостиницы</html>".encode())
        elif mode == "flood":
            said("болтовня " * 700_000)
        elif mode == "null":
            said(None)
        elif mode == "chatter":
            said("Конечно! Вот что обсудили: всё хорошо.")
        elif mode == "slow":
            time.sleep(5)
            said(SUMMARY.replace("Анна", "Собеседник 1"))
        elif mode == "ok":
            said(SUMMARY)
        else:
            self.reply(500, {"error": {"message": "сломался"}})


def written(reco, name, segments=None):
    """Встреча с готовой расшифровкой: модели не нужны."""
    folder = meeting(reco.home, name)
    own = [{"start_ms": 0, "end_ms": 900, "text": WORDS, "speaker": "me"},
           {"start_ms": 1000, "end_ms": 1900, "text": "Слышно хорошо.", "speaker": "them", "voice": 1}]
    (folder / "transcript.json").write_text(json.dumps({"segments": segments or own}), "utf-8")
    return folder


def service(mode, via="openai"):
    return {"via": via, "model": "м", "url": f"{URL}/{mode}"}


def refused(reco, do, **more):
    """Просьба, в которой Reco обязан отказать: встреча занята."""
    try:
        ask(reco, do, **more)
    except AssertionError as e:
        assert "обрабатывается" in str(e), e
    else:
        raise AssertionError(f"«{do}» выполнено посреди обработки")


def kill_worker(reco):
    kill = "Get-CimInstance Win32_Process -Filter \"ParentProcessId=%d AND Name='reco-worker.exe'\" | ForEach-Object { Stop-Process -Id $_.ProcessId -Force; 1 }"
    done = subprocess.run(["powershell.exe", "-NoProfile", "-Command", kill % reco.process.pid], check=True, capture_output=True, text=True)
    assert done.stdout.strip(), "помощник уже закончил, убивать некого"


def silent_log(reco, *words):
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not (found := [w for w in words if w in log]), f"в журнале слова встречи: {found}"


def answers():
    """Сервис итогов отвечает мусором. Причина названа верно, встреча цела, очередь идёт дальше."""
    # что ответили, какой назовём причину и сколько раз спросим
    cases = {"hangup": ("offline", 1), "page": ("answer", 2), "flood": ("answer", 2), "null": ("answer", 2), "chatter": ("answer", 2)}
    recos = {}
    for mode in cases:
        reco = recos[mode] = prepare(f"answers-{mode}", models_too=False)
        reco.save({"apps": ["нет.exe"], "widget": False, "summary": service(mode)})
        written(reco, "2026.12.20-1500")
        reco.start()
    for mode, (kind, times) in cases.items():
        reco = recos[mode]
        failed = reco.wait("process.failed", 20)
        asked = sum(m == mode for m, *_ in Service.asked)
        assert (failed["kind"], asked) == (kind, times) and failed["retry_in_s"] <= 60, (mode, failed, asked)
        folder = reco.home / "meetings/2026.12.20-1500"
        assert not (folder / "summary.md").exists() and (folder / "transcript.json").exists(), mode
        assert "Повторю позже" in reco.menu(), reco.menu()
        silent_log(reco, "улитка", "гостиницы", "болтовня", "Конечно")
    reco = recos["chatter"]
    # запасной сервис спасает
    ask(reco, "set", values={"summary_backup": service("ok")})
    reco.send("Повторить обработку")
    reco.wait("process.done")
    for reco in recos.values():
        close(reco)
    return "обрыв, страница входа, 12 МБ болтовни и пустой ответ названы верно, запасной сервис выручил"


def wordless():
    """Во встрече не говорили: выдуманного текста нет, человека не зовут."""
    reco = prepare("wordless")
    reco.save({"apps": ["нет.exe"], "widget": False, "know": False, "summary": service("ok"),
               "hooks": processing.hooks(reco, "meeting.failed", "summary.ready")})
    second, rng = np.arange(RATE * 25) / RATE, np.random.default_rng(1)
    music = sum(np.sin(2 * np.pi * f * second) for f in (262, 330, 392)) * (0.5 + 0.5 * np.sin(2 * np.pi * 2 * second)) * 0.1
    mic, call = SOUND
    nothing, none = np.zeros(RATE * 25, "f4"), np.zeros(len(mic), "f4")
    cases = {"1001": (nothing, nothing), "1002": (rng.normal(0, 0.01, RATE * 25), rng.normal(0, 0.03, RATE * 25)), "1003": (nothing, music),
             "1004": (nothing[:RATE], nothing[:RATE]), "1005": (mic, none)}
    for name, sound in cases.items():
        processing.SOUND = sound
        meeting(reco.home, f"2026.12.20-{name}")
    processing.SOUND = SOUND
    reco.start()
    read = lambda name: json.loads((reco.home / f"meetings/2026.12.20-{name}/transcript.json").read_text("utf-8"))["segments"]
    reco.wait("text.ready", 60, count=len(cases))
    reco.wait("process.done", 20, count=len(cases) + 1)
    reco.wait("process.empty", 20, count=len(cases) - 1)
    texts = {name: " ".join(s["text"] for s in read(name)) for name in cases}
    assert not any(texts[n] for n in ("1001", "1002", "1003", "1004")), f"текст из ничего: {texts}"
    assert {s["speaker"] for s in read("1005")} == {"me"}, read("1005")
    assert [h["event"] for h in heard(reco)] == ["summary.ready"] and "Нужна помощь" not in reco.menu(), (heard(reco), reco.menu())
    close(reco)
    return "тишина, шум, музыка и одна секунда — без единого слова и без тревоги, монолог подписан мной"


def broken_model():
    """Файл модели испорчен: причина понятна, запись встреч от этого не страдает."""
    reco = prepare("model", models_too=False)
    processing.models(reco.home)
    for path in (reco.home / "models").glob("*.gguf"):
        half = path.stat().st_size // 2
        data = path.open("rb").read(half)
        path.unlink()  # это ссылка на настоящую модель, а не она сама
        path.write_bytes(data)
    folder = meeting(reco.home, "2026.12.20-1600")
    reco.start()
    time.sleep(6)
    failed = [e["d"] for e in reco.events("process.failed")]
    menu = reco.menu()
    assert (folder / "mic.opus").exists() and not (folder / "transcript.json").exists()
    assert "Скачать модели расшифровки" in menu or failed and failed[-1]["kind"] == "model", (failed, menu)
    reco.quit()
    return f"сказано: {failed[-1]['text'] if failed else 'модели надо скачать заново'}"


def meddling():
    """Человек правит встречу, пока она обрабатывается: ни правка, ни встреча не теряются."""
    reco = prepare("meddling")
    reco.save({"apps": ["нет.exe"], "widget": False, "know": False, "summary": service("slow")})
    folder = meeting(reco.home, "2026.12.20-1700")
    reco.start()
    reco.wait("worker.started")
    ask(reco, "title", id=folder.name, title="Аметист")
    refused(reco, "trash", ids=[folder.name])
    reco.wait("text.ready", 50)
    while not any(m == "slow" for m, *_ in Service.asked):
        time.sleep(0.1)
    time.sleep(1)
    refused(reco, "split", id=folder.name, line=2, start=9000)
    # итоги уже пишутся, в них голоса ещё без имён
    ask(reco, "name", id=folder.name, who="1", name="Анна")
    reco.wait("process.done", 20, count=2)
    time.sleep(0.5)
    meta, names = (json.loads((folder / n).read_text("utf-8")) for n in ("meta.json", "speakers.json"))
    summary, text = ((folder / n).read_text("utf-8") for n in ("summary.md", "transcript.md"))
    assert meta["title"] == "Аметист" and "Анна" in json.dumps(names, ensure_ascii=False) and "Анна:" in text, (meta, names)
    assert "Собеседник 1" not in summary and "Анна: исправить" in summary, f"в итогах прежнее имя: {summary}"
    silent_log(reco, "Аметист", "Анна")
    close(reco)
    return "тема и имя, данные посреди обработки, на месте, итоги — с новым именем"


def killed_text():
    """Помощник убит посреди расшифровки: повтор без потерь и дублей."""
    reco = prepare("killed-text")
    reco.save({"apps": ["нет.exe"], "widget": False, "know": False})
    folder = meeting(reco.home, "2026.12.20-1830", times=3)
    reco.start()
    reco.wait("worker.started")
    time.sleep(1.5)
    kill_worker(reco)
    failed = reco.wait("process.failed")
    assert failed["kind"] == "worker" and not (folder / "transcript.json").exists(), failed
    reco.send("Повторить обработку")
    reco.wait("process.done", 60)
    text = json.loads((folder / "transcript.json").read_text("utf-8"))["segments"]
    ends = [s["start_ms"] for s in text]
    assert ends == sorted(ends) and ends[-1] > 2 * 30_000 and not list(folder.glob("*.tmp")), (len(ends), ends[-3:])
    close(reco)
    return f"расшифровка готова со второго раза, реплик {len(text)}"


def killed():
    """Помощник убит, пока ждал итоги: повтор без потерь."""
    reco = prepare("killed", models_too=False)
    reco.save({"apps": ["нет.exe"], "widget": False, "summary": service("slow")})
    folder = written(reco, "2026.12.20-1800")
    reco.start()
    reco.wait("process.started")
    time.sleep(2)
    kill_worker(reco)
    failed = reco.wait("process.failed")
    assert failed["kind"] == "worker" and not (folder / "summary.md").exists(), failed
    reco.send("Повторить обработку")
    reco.wait("process.done", 15)
    assert (folder / "summary.md").exists() and not list(folder.glob("*.tmp"))
    close(reco)
    return "итоги готовы со второго раза, обрывков нет"


def hooks():
    """Хук висит, падает, пишет 10 МБ и оставляет потомка. В пути пробел, `&`, `%` и скобка."""
    reco = prepare("папка & 100% (ё)", models_too=False)
    own = lambda n, code: (reco.home / f"{n}.py").write_text(code, "utf-8")
    own("hang", "import time\ntime.sleep(60)")
    own("fall", "import sys\nprint('упал')\nsys.exit(3)")
    own("flood", "for _ in range(100_000): print('ж' * 50)")
    own("child", "import pathlib, subprocess, sys\np = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(40)'])\n"
                 "pathlib.Path('child.pid').write_text(str(p.pid))")
    line = lambda n: {"event": "summary.ready", "run": f'"{sys.executable}" {n}.py {{session}}'}
    reco.save({"apps": ["нет.exe"], "widget": False, "hook_seconds": 3, "summary": service("ok"),
               "hooks": [line(n) for n in ("hang", "fall", "flood", "child")] + processing.hooks(reco, "summary.ready")})
    folder = written(reco, "2026.12.20-1900")
    began = time.monotonic()
    reco.start()
    reco.wait("hook.done", 20, count=3)
    failed = [e["d"].get("code") for e in reco.events("hook.failed")]
    assert failed == [None, 3], reco.events("hook.failed")
    said = heard(reco)
    assert len(said) == 1 and said[0]["argument"] == said[0]["session"] == str(folder), said
    size = sum(p.stat().st_size for p in (reco.home / "logs").glob("hooks*.txt"))
    assert size < 25_000_000, f"вывод хуков занял {size} байт"
    close(reco)
    # потомок хука живёт сам по себе и держит папку проверки
    subprocess.run(["taskkill", "/F", "/PID", (reco.home / "child.pid").read_text()], capture_output=True)
    return f"зависший снят через 3 с, следующие сработали, всё за {time.monotonic() - began:.0f} с"


def odd_calendar():
    """WinCal отвечает не то: мусор, молчание, пересечения и темы в тысячу знаков."""
    name = os.environ["RECO_CALENDAR_PIPE"] + "-odd"
    say = {"answer": []}
    Calendar(lambda q: time.sleep(7) if say["answer"] == "молчание" else say["answer"], name)
    reco = prepare("calendar", models_too=False, calendar=True)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.save({"apps": ["нет.exe"], "widget": False, "process": False})
    folder = written(reco, "2026.12.20-1400")
    began = time.time() - 3 * 3600
    meta = json.loads((folder / "meta.json").read_text("utf-8"))
    meta["started"] = datetime.fromtimestamp(began).astimezone().isoformat(timespec="milliseconds")
    (folder / "meta.json").write_text(json.dumps(meta), "utf-8")
    reco.start()
    long = "Очень <b>длинная</b> тема 🦄 " * 40
    good = event(long, began)
    rubbish = [None, 5, "строка", [], {}, {"start": "вчера"}, {**good, "start": -5}, {**good, "start": good["end"], "end": good["start"], "title": "Назад"},
               {**good, "title": None, "people": "Анна"}, {**good, "title": "Отменена", "response": "declined"}, {**good, "title": "День", "allDay": True}]
    seen = []
    for n, answer in enumerate(([], 7, None, {"events": "нет"}, {"events": rubbish[:8]}, {"events": rubbish + [good] * 300},
                                {"events": [good] * 3000}, "молчание"), 1):
        say["answer"] = answer
        before = len(reco.events("calendar.asked"))
        ask(reco, "calendar", id=folder.name)
        reco.wait("calendar.asked", 15, count=before + 1)
        time.sleep(0.3)
        seen.append((json.loads((folder / "meta.json").read_text("utf-8")).get("calendar") or {}).get("title"))
    assert seen[:5] == [None] * 5 and seen[5:] == [long.strip()] * 3, [s and s[:20] for s in seen]
    errors = [bool(e["d"]["error"]) for e in reco.events("calendar.asked")][-len(seen):]
    assert errors == [True] * 4 + [False] * 2 + [True] * 2, reco.events("calendar.asked")
    ask(reco, "state")
    silent_log(reco, "длинная", "Отменена")
    close(reco)
    return "мусор и молчание не мешают, верная встреча найдена среди трёхсот одинаковых"


if __name__ == "__main__":
    assert len(list(MODELS.glob("*.gguf"))) >= 3, f"в {MODELS} нет моделей: скачай их в меню Reco или задай RECO_MODELS"
    WORK.mkdir(parents=True, exist_ok=True)
    SOUND = processing.SOUND = processing.tracks()
    server = Server(("127.0.0.1", 0), Rough)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    URL = processing.URL = f"http://127.0.0.1:{server.server_port}"
    # тишину и шум готовит подмена общего звука, поэтому этот сценарий идёт раньше остальных
    run({"не говорили": wordless}, {"мусор вместо итогов": answers, "испорченная модель": broken_model, "правка на ходу": meddling,
         "помощник убит посреди итогов": killed, "помощник убит посреди текста": killed_text, "хуки": hooks, "странный календарь": odd_calendar})
