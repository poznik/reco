"""Проверка обработки: расшифровка, голоса, эхо, итоги, хуки, повторы и удаление звука, около минуты.

    python tools/build.py && python tools/check_processing.py [СЦЕНАРИЙ…]

Встреча вымышленная и озвучена голосами Windows, итоги готовит поддельный сервис на этом ПК.
Модели берутся из `Reco/models` или из папки в переменной RECO_MODELS. Нужны ffmpeg и numpy.
Настоящий микрофон не открывается. Сценарий `fetch` скачивает с Hugging Face 1 МБ.
"""
import json
import os
import pathlib
import re
import subprocess
import sys
import threading
import time
import _winapi
from datetime import datetime, timedelta
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

import numpy as np

import analyze
from check_capture import RATE, WORK, run
from check_tray import SLOW, Calendar, Reco, ask, event

ROOT = pathlib.Path(__file__).resolve().parent.parent
MODELS = pathlib.Path(os.environ.get("RECO_MODELS") or pathlib.Path.home() / "Reco/models")
PRINTS = "ecapa"  # модель, по которой узнаются голоса
VOICE = ROOT / "target/live/processing"
# кто, голос Windows, во сколько раз сдвинуть тембр: так из двух голосов получаются три разных человека
PEOPLE = {"я": ("Pavel", 1.0), "Анна": ("Irina", 1.0), "Вера": ("Irina", 0.8)}
TALK = [
    ("я", "Коллеги, добрый день. Давайте начнём с выпуска новой версии."),
    ("Анна", "Привет. Сборка готова, но упали два теста, поэтому выкладку я остановила."),
    ("Вера", "А почему мы узнали об этом только сегодня? Договаривались проверять в понедельник."),
    ("я", "Хорошо. Сколько времени нужно на исправление?"),
    ("Анна", "Думаю, часа три. К шести вечера всё будет готово."),
    ("Вера", "Тогда я завтра утром проверю и напишу в общий чат."),
]
SUMMARY = ("Вот заметка.\n## О чём была встреча\nОбсудили выпуск.\n## Ключевые моменты\n- Упали два теста.\n"
           "## Решения\nВыпуск отложили.\n## Задачи\n— Анна: исправить тесты (сегодня).\n")
HOOK = """import json, pathlib, sys
event = json.load(sys.stdin)
out = pathlib.Path(sys.argv[2]) / "hooks.jsonl"
with out.open("a", encoding="utf-8") as f:
    f.write(json.dumps({**event, "argument": sys.argv[1]}) + "\\n")
print("вывод хука")
"""


class Service(BaseHTTPRequestHandler):
    """Поддельные сервисы. Первая часть адреса говорит, как отвечать."""
    asked, healthy = [], threading.Event()

    def do_GET(self):
        """Списки моделей: у «альфы» уровни свои, о «бете» сервис молчит."""
        mode, path = self.path.strip("/").split("/", 1)
        if mode == "down":
            return self.reply(500, {"error": {"message": "сломался"}})
        if path == "models":
            return self.reply(200, {"data": [{"id": "beta"}, {"id": "text-embedding"}, {"id": "alpha", "name": "Альфа", "effort": {
                "supported_levels": ["low", "max"], "default_level": "max"}}]})
        if path == "api/tags":
            return self.reply(200, {"models": [{"name": "думает:8b"}, {"name": "просто:1b"}]})
        self.reply(404, {})

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        mode, path = self.path.strip("/").split("/", 1)
        self.asked.append((mode, path, body, dict(self.headers)))
        code, answer = 200, {}
        if mode == "slow":
            time.sleep(4)
        if mode == "down":
            code, answer = 500, {"error": {"message": "сломался"}}
        elif mode == "refused" or mode == "locked" and not self.healthy.is_set():
            code, answer = 401, {"error": {"message": "bad key"}}
        elif path == "v1/messages":
            answer = {"stop_reason": "end_turn", "content": [{"type": "thinking", "thinking": ""},
                                                             {"type": "text", "text": SUMMARY}]}
        elif path == "api/chat":
            answer = {"done_reason": "stop", "message": {"content": "<think>думаю</think>" + SUMMARY}}
        elif path == "chat/completions":
            answer = {"choices": [{"finish_reason": "stop", "message": {"content": SUMMARY}}]}
        elif path == "api/show":
            answer = {"capabilities": ["completion", *["thinking"] * body["model"].startswith("думает")]}
        else:
            code = 404
        self.reply(code, answer)

    def reply(self, code, answer):
        data = json.dumps(answer).encode()
        self.send_response(code)
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_):
        pass


def sound(path, *filters):
    out = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), *filters, "-ar", str(RATE), "-ac", "1", "-f",
                          "f32le", "-"], capture_output=True, check=True).stdout
    return np.frombuffer(out, "<f4")


def tracks():
    """Дорожки вымышленной встречи: микрофон с эхом собеседников и звонок."""
    VOICE.mkdir(parents=True, exist_ok=True)
    todo = [{"file": str(VOICE / f"{i}.wav"), "voice": PEOPLE[who][0], "pitch": "0%", "rate": "0%", "text": text}
            for i, (who, text) in enumerate(TALK)]
    listing = VOICE / "talk.json"
    text = json.dumps(todo, ensure_ascii=False)
    if not listing.exists() or listing.read_text("utf-8") != text:
        listing.write_text(text, "utf-8")
        subprocess.run(["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                        str(ROOT / "tools/live/synth.ps1"), "-List", str(listing)], check=True, timeout=60)
    mic, call = np.zeros(RATE * 90, "f4"), np.zeros(RATE * 90, "f4")
    at = RATE // 2
    for i, (who, _) in enumerate(TALK):
        k = PEOPLE[who][1]
        x = sound(VOICE / f"{i}.wav", "-af",
                  f"aresample=48000,asetrate={int(48000 * k)},aresample=48000,atempo={1 / k:.4f},loudnorm=I=-22:TP=-3")
        (mic if who == "я" else call)[at:at + len(x)] += x
        at += len(x) + int(RATE * 0.6)
    mic, call = mic[:at], call[:at]
    mic[1900:] += call[:-1900] * 0.12
    return mic, call


def meeting(home, name, times=1, shift=0):
    """`shift` — с какой секунды начинается разговор: то, что раньше, уходит в конец."""
    folder = home / "meetings" / name
    folder.mkdir(parents=True)
    for track, x in zip(("mic", "call"), SOUND):
        x = np.roll(x, -int(shift * RATE))
        subprocess.run(["ffmpeg", "-v", "error", "-f", "f32le", "-ar", str(RATE), "-ac", "1", "-i", "-", "-c:a", "libopus",
                        "-b:a", "32k", str(folder / f"{track}.opus")], input=np.tile(x, times).astype("<f4").tobytes(), check=True)
    meta = {"started": "2026-12-20T10:00:00+04:00", "ended": "2026-12-20T10:01:00+04:00",
            "duration_seconds": len(SOUND[0]) * times // RATE, "title": None}
    (folder / "meta.json").write_text(json.dumps(meta), "utf-8")
    return folder


def models(home, *skip):
    (home / "models").mkdir()
    for path in MODELS.glob("*.gguf"):
        if not path.name.startswith(skip or ("нет такой",)):
            os.link(path, home / "models" / path.name)


def prepare(name, *skip, models_too=True, **settings):
    # без модели голосов Reco предложил бы её скачать, а это 83 МБ
    settings = {"know": any(MODELS.glob(PRINTS + "*")), **settings}
    reco = Reco(name, start=False, process=True, **settings)
    (reco.home / "hook.py").write_text(HOOK, "utf-8")
    if models_too:
        models(reco.home, *skip)
    return reco


def hooks(reco, *events):
    run = f'"{sys.executable}" hook.py {{session}} "{reco.home}"'
    return [{"event": e, "run": run} for e in events]


def heard(reco):
    path = reco.home / "hooks.jsonl"
    return [json.loads(line) for line in path.read_text("utf-8").splitlines()] if path.exists() else []


def plain(text):
    return re.findall(r"\w+", text.lower().replace("ё", "е"))


def close(reco):
    reco.quit()
    assert not (e := [e for e in reco.events() if e["lvl"] == "error"]), e


def full():
    """Встреча проходит все этапы. Основной сервис сломан, итоги готовит запасной. Звук удаляется сразу."""
    reco = prepare("full")
    reco.save({"apps": ["нет.exe"], "user_name": "Борис", "keep_audio_days": 0,
               "summary": {"via": "openai", "model": "м", "url": f"{URL}/down", "effort": "high"},
               "summary_backup": {"via": "ollama", "model": "м", "url": f"{URL}/ok", "effort": "on"},
               "hooks": hooks(reco, "transcript.ready", "summary.ready", "meeting.failed")})
    folder = meeting(reco.home, "2026.12.20-1000")
    # календарь подобрал соседнюю встречу: её тема не должна попасть в итоги
    meta = json.loads((folder / "meta.json").read_text("utf-8"))
    meta["calendar"] = {"title": "Чужая планёрка", "attendees": ["Анна Лесная"]}
    (folder / "meta.json").write_text(json.dumps(meta), "utf-8")
    reco.start()
    done = reco.wait("text.ready", 50)
    text = json.loads((folder / "transcript.json").read_text("utf-8"))
    parts = text["segments"]
    assert {"engine", "model", "created_at"} <= set(text) and {p["speaker"] for p in parts} == {"me", "them"}, text
    assert parts == sorted(parts, key=lambda p: p["start_ms"]) and all(p["start_ms"] < p["end_ms"] for p in parts), parts
    for me in (True, False):
        want = set(plain(" ".join(t for who, t in TALK if (who == "я") == me)))
        got = set(plain(" ".join(p["text"] for p in parts if (p["speaker"] == "me") == me)))
        assert len(want & got) >= len(want) * 0.8, f"слова {'мои' if me else 'чужие'}: нет {want - got}"
    mine = plain(" ".join(p["text"] for p in parts if p["speaker"] == "me"))
    assert not {"тесты", "понедельник", "чат"} & set(mine) and done["echo_words"] > 25, (mine, done)
    who = {word: p.get("voice") for p in parts for word in plain(p["text"])}
    assert who["сборка"] != who["понедельник"] and who["понедельник"] == who["чат"], who
    assert done["peak_mb"] < 500, done
    page = (folder / "transcript.md").read_text("utf-8")
    assert page.startswith("# 2026.12.20-1000\n\n") and "**[0:00] Борис:** Коллеги" in page and "Собеседник 2:" in page, page
    assert json.loads((folder / "speakers.json").read_text("utf-8")) == {
        "names": {"me": "Борис"}, "sources": {"me": "settings"}}
    reco.wait("hook.done", count=2)
    summary = (folder / "summary.md").read_text("utf-8")
    assert summary.startswith("## О чём была встреча\nОбсудили выпуск.\n\n## Ключевые моменты\n"), summary
    prompts = [b["messages"][0]["content"] for mode, _, b, _ in Service.asked if mode == "down"]
    efforts = {b.get("reasoning_effort", b.get("think")) for mode, path, b, _ in Service.asked if mode == "down" or path == "api/chat"}
    assert efforts == {"high", True}, f"уровень рассуждений не дошёл: {efforts}"
    assert prompts and "Борис: Коллеги" in prompts[0] and "2026-12-20 10:00" in prompts[0], prompts
    assert "Анна Лесная" in prompts[0] and "Чужая планёрка" not in prompts[0], prompts
    assert reco.wait("audio.deleted")["files"] == ["mic.opus", "call.opus"] and not list(folder.glob("*.opus"))
    said = heard(reco)
    assert [h["event"] for h in said] == ["transcript.ready", "summary.ready"], said
    assert all(h["argument"] == h["session"] == str(folder) for h in said), said
    assert "вывод хука" in (reco.home / "logs/hooks.txt").read_text("utf-8", "replace")
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not re.search("Коллеги|Обсудили выпуск|Борис", log), "в журнал попали слова или имя"
    close(reco)
    return f"{done['length_s']} с звука за {done['ms'] / 1000:.0f} с, пик {done['peak_mb']:.0f} МБ, эха убрано {done['echo_words']} слов, голосов {done['voices']}"


def stuck():
    """Сервис не принимает ключ: Reco говорит об этом, не долбится и повторяет по просьбе."""
    reco = prepare("stuck", models_too=False)
    reco.save({"apps": ["нет.exe"], "summary": {"via": "anthropic", "url": f"{URL}/locked", "effort": "max"},
               "hooks": hooks(reco, "meeting.failed", "summary.ready")})
    older, folder = meeting(reco.home, "2026.12.20-1059"), meeting(reco.home, "2026.12.20-1100")
    part = {"start_ms": 0, "end_ms": 900, "text": "Проверка.", "speaker": "me"}
    for f in older, folder:
        (f / "transcript.json").write_text(json.dumps({"segments": [part]}), "utf-8")
    reco.start()
    failed = reco.wait("process.failed", count=2)
    assert failed["kind"] == "key" and failed["retry_in_s"] is None, failed
    assert "Встреча 20.12 в 11:00: сервис не принял ключ" in reco.menu()
    reco.wait("hook.done", count=2)
    asked = sum(mode == "locked" for mode, *_ in Service.asked)
    assert asked == 2 and heard(reco)[0]["stage"] == "summary", asked
    told = [e["d"]["title"] for e in reco.events("tray.notice")].count("Итоги не готовы")
    assert told == 1, f"об одной беде сказано {told} раз"
    Service.healthy.set()
    # повторный выбор того же сервиса: проверочный запрос, и ждавшие встречи идут дальше
    reco.send("Anthropic, по ключу")
    reco.wait("process.done", count=2)
    assert reco.settings()["summary"]["url"].endswith("/locked"), "выбор в меню стёр адрес сервиса"
    body, headers = [(b, h) for mode, _, b, h in Service.asked if mode == "locked"][-1]
    assert body["output_config"] == {"effort": "max"} and body["max_tokens"] == 64_000, body
    assert (folder / "summary.md").exists() and "Anthropic-Version" in {k.title() for k in headers}, headers
    reco.wait("hook.done", count=4)
    assert not (folder / ".reco.json").exists() and "Повторить обработку" not in reco.menu()
    reco.send("Не готовить")
    assert reco.settings()["summary"] is None
    close(reco)
    return "неверный ключ — по запросу на встречу и одно уведомление, после выбора сервиса заново итоги готовы"


def meanwhile():
    """Пока итоги пишутся заново, человек правит прежние, тему и имена: ничего из этого не пропадает."""
    reco = prepare("meanwhile", models_too=False)
    reco.save({"apps": ["нет.exe"], "summary": {"via": "anthropic", "url": f"{URL}/slow"}})
    edited, plain = meeting(reco.home, "2026.12.20-1700"), meeting(reco.home, "2026.12.20-1800")
    part = {"start_ms": 0, "end_ms": 900, "text": "Проверка.", "speaker": "them", "voice": 1}
    for f in edited, plain:
        (f / "transcript.json").write_text(json.dumps({"segments": [part]}), "utf-8")
        (f / "summary.md").write_text("## Решения\n- прежнее\n", "utf-8")
    reco.start()
    ask(reco, "retry", ids=[edited.name, plain.name], stage="summary")
    for n, f in enumerate((plain, edited), 1):  # свежая первой
        assert reco.wait("process.started", count=n)["folder"] == f.name
        time.sleep(1)
        ask(reco, "title", id=f.name, title="Своя тема")
        ask(reco, "name", id=f.name, who="1", name="Анна Лесная")
        if f == edited:
            ask(reco, "summary", id=f.name, sections=[{"title": "Решения", "lines": [{"text": "исправлено рукой", "item": True}]}])
        reco.wait("process.done", 20, count=n)
    time.sleep(0.5)
    texts = [(f / "summary.md").read_text("utf-8") for f in (plain, edited)]
    metas = [json.loads((f / name).read_text("utf-8")) for f in (plain, edited) for name in ("meta.json", "speakers.json")]
    close(reco)
    assert "прежнее" not in texts[0], f"итоги не обновились: {texts[0]}"
    assert "исправлено рукой" in texts[1], f"правка пропала: {texts[1]}"
    assert [m.get("title") for m in metas[::2]] == ["Своя тема"] * 2 and all(m["voices"] == {"1": "Анна Лесная"} for m in metas[1::2]), metas
    return "правка итогов, тема и имя на месте, нетронутые итоги обновлены"


def fetch():
    """Модели нет: Reco просит скачать, докачивает начатое и расшифровывает. Старый звук удаляется по сроку."""
    reco = prepare("fetch", "silero")
    old = meeting(reco.home, "2026.11.01-1000")
    kept = meeting(reco.home, "2026.11.02-1000")
    (old / "transcript.json").write_text('{"segments": []}', "utf-8")
    (kept / "meta.json").unlink()  # не расшифрована и не встанет в очередь
    for folder in (old, kept):
        for path in folder.glob("*.opus"):
            os.utime(path, (time.time() - 15 * 86_400,) * 2)
    fresh = meeting(reco.home, "2026.12.20-1200")
    reco.start()
    reco.wait("process.no_models")
    assert not list(old.glob("*.opus")) and len(list(kept.glob("*.opus"))) == 2, "срок хранения звука"
    assert "Скачать модели расшифровки (2 МБ)" in reco.menu()
    whole = next(MODELS.glob("silero*.gguf"))
    (reco.home / "models" / whole.with_suffix(".part").name).write_bytes(whole.read_bytes()[:700_000])
    reco.send("Скачать модели")
    ready = reco.wait("model.ready", 40)
    assert ready["resumed_from"] == 700_000, ready
    reco.wait("process.done", 40)
    assert (fresh / "transcript.json").exists() and "Скачать модели" not in reco.menu()
    close(reco)
    return "модель докачана с середины, встреча расшифрована, звук старше 14 дней удалён только у расшифрованной"


def interrupted():
    """Запись важнее: обработка уступает ей и потом начинает заново. Падение помощника встречу не портит."""
    reco = prepare("interrupted")
    folder = meeting(reco.home, "2026.12.20-1300", times=5)
    reco.start()
    reco.wait("worker.started")
    time.sleep(1.5)
    assert "Расшифровываю: " in reco.menu()
    reco.send("Записать сейчас")
    dropped = reco.wait("process.dropped")
    assert dropped["recording"], dropped
    time.sleep(3)
    assert len(reco.events("worker.started")) == 1, "во время записи обработка не начинается"
    reco.send("Не сохранять эту встречу")
    reco.wait("worker.started", count=2)
    time.sleep(1)
    kill = "Get-CimInstance Win32_Process -Filter \"ParentProcessId=%d AND Name='reco-worker.exe'\" | ForEach-Object { Stop-Process -Id $_.ProcessId -Force }"
    subprocess.run(["powershell.exe", "-NoProfile", "-Command", kill % reco.process.pid], check=True)
    failed = reco.wait("process.failed")
    assert failed["kind"] == "worker" and 50 < failed["retry_in_s"] <= 60, failed
    assert not (folder / "transcript.json").exists() and "Повторю позже: обработка оборвалась" in reco.menu()
    reco.send("Повторить обработку")
    reco.wait("process.done", 60)
    state = folder / ".reco.json"
    assert (folder / "transcript.json").exists() and "text" not in (json.loads(state.read_text("utf-8")) if state.exists() else {})
    close(reco)
    return "запись прервала расшифровку, снятый помощник запущен снова, встреча расшифрована"


def voices():
    """Имя, данное в одной встрече, появляется у того же голоса в другой. Отмена и «Забыть» возвращают всё назад."""
    assert any(MODELS.glob(PRINTS + "*")), f"в {MODELS} нет модели голосов: скачай её в меню Reco"
    reco = prepare("voices")
    reco.save({**reco.settings(), "hooks": hooks(reco, "meeting.updated", "meeting.failed")})
    fresh = meeting(reco.home, "2026.12.20-1500", times=4)
    # в прошлой встрече первой говорит Вера: номера голосов там другие
    past = meeting(reco.home, "2026.12.19-1500", times=4, shift=sum(len(sound(VOICE / f"{i}.wav")) for i in (0, 1)) / RATE + 1)
    read = lambda f, name: json.loads((f / name).read_text("utf-8"))
    reco.start()
    printed = reco.wait("voices.printed", 50, count=2)
    reco.wait("voices.matched", count=3)  # при запуске и после каждой встречи

    def voice(folder, word):
        return next(str(p["voice"]) for p in read(folder, "transcript.json")["segments"] if word in plain(p["text"]))

    anna, same = voice(fresh, "сборка"), voice(past, "сборка")
    assert anna != same, "прошлая встреча должна начинаться другим голосом"
    before = {n: (past / n).read_bytes() for n in ("speakers.json", "transcript.md")}
    undo = ask(reco, "name", id=fresh.name, who=anna, name="Анна Лесная")
    assert [m["id"] for m in undo["more"]] == [past.name], undo
    cast = read(past, "speakers.json")
    assert cast["voices"] == {same: "Анна Лесная"} and cast["sources"]["voices"] == {same: "voice"}, cast
    assert "them" not in cast["names"], "имя по голосу не должно выглядеть подтверждённым"
    assert "Анна Лесная:**" in (past / "transcript.md").read_text("utf-8")
    reco.wait("hook.done", count=2)
    assert {h["folder"] for h in heard(reco)} == {fresh.name, past.name} and {h["event"] for h in heard(reco)} == {"meeting.updated"}

    ask(reco, "restore", id=fresh.name, files=undo)
    assert {n: (past / n).read_bytes() for n in before} == before, "отмена вернула не всё"
    assert not read(fresh, "speakers.json").get("voices")

    ask(reco, "name", id=fresh.name, who=anna, name="Анна Лесная")
    known = ask(reco, "people")
    assert [(p["name"], p["meetings"], p["sample"]["id"]) for p in known] == [("Анна Лесная", 2, fresh.name)], known
    gone = ask(reco, "forget_voice", name="Анна Лесная")
    assert len(gone) == 2 and ask(reco, "people") == [] and "v" not in read(past, ".reco.json")["prints"]["voices"][same]
    assert read(past, "speakers.json")["voices"] == {same: "Анна Лесная"}, "имена остаются"
    ask(reco, "remember_voice", prints=gone)
    assert ask(reco, "people") == known
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not re.search("Лесная|[0-9a-f]{64}", log), "в журнал попало имя или отпечаток"
    close(reco)
    return f"имя перешло в прошлую встречу и вернулось назад, отпечатки за {printed['ms'] / 1000:.1f} с, пик {printed['peak_mb']:.0f} МБ"


def outlived():
    """Reco погиб, пока работал первый хук из двух: первый закончит сам, второй выполнится после запуска."""
    reco = prepare("outlived", models_too=False)
    run = hooks(reco, "meeting.failed")[0]["run"]
    folder = meeting(reco.home, "2026.12.20-1900")
    (folder / "transcript.json").write_text(json.dumps({"segments": [{"start_ms": 0, "end_ms": 900, "text": "Проверка.", "speaker": "me"}]}), "utf-8")
    reco.save({"apps": ["нет.exe"], "summary": {"via": "anthropic", "url": f"{URL}/refused"},
               "hooks": [{"event": "meeting.failed", "run": line} for line in (f"ping -n 5 127.0.0.1 >nul & {run}", run)]})
    state = lambda: json.loads((folder / ".reco.json").read_text("utf-8")).get("hooks")
    reco.start()
    reco.wait("process.failed")
    end = time.time() + 5
    while (state() or [{}])[0].get("from") != 1 and time.time() < end:
        time.sleep(0.05)
    reco.process.kill()
    assert [(h["event"], h.get("from")) for h in state()] == [("meeting.failed", 1)] and not heard(reco), (state(), heard(reco))
    end = time.time() + 15 * SLOW
    while not heard(reco) and time.time() < end:
        time.sleep(0.1)
    assert len(heard(reco)) == 1, "начатый хук не закончил сам"
    reco.start()
    reco.wait("hook.done")
    assert [h["stage"] for h in heard(reco)] == ["summary"] * 2 and len(reco.events("hook.again")) == 1, heard(reco)
    assert not state(), state()
    close(reco)
    return "Reco убит посреди первого хука: он закончил сам, второй выполнен после запуска, повторов нет"


def calendar():
    """Тема и участники приходят из календаря: для идущей записи и для той, что закончилась без него."""
    now = time.time()
    busy = {"error": "WinCal ещё читает календари"}
    say = {"answer": busy}
    # канал свой: соседние сценарии идут одновременно, и им календарь не нужен
    name = os.environ["RECO_CALENDAR_PIPE"] + "-own"
    fake = Calendar(lambda q: say["answer"], name)
    reco = prepare("calendar", models_too=False, calendar=True)
    reco.env = {"RECO_CALENDAR_PIPE": name}
    reco.save({"apps": ["нет.exe"], "tail_seconds": 2, "min_seconds": 2, "process": False, "hooks": hooks(reco, "meeting.updated")})
    folder = meeting(reco.home, "2026.12.20-1400")
    (folder / "transcript.json").write_text('{"segments": []}', "utf-8")
    began = datetime.fromisoformat("2026-12-20T10:00:00+04:00").timestamp()
    meta = json.loads((folder / "meta.json").read_text("utf-8"))
    # встречи старше двух недель Reco в календаре не ищет, поэтому она сегодняшняя
    began = now - 3 * 3600
    meta["started"] = datetime.fromtimestamp(began).astimezone().isoformat(timespec="milliseconds")
    (folder / "meta.json").write_text(json.dumps(meta), "utf-8")
    read = lambda name: json.loads((folder / name).read_text("utf-8")) if (folder / name).exists() else {}
    reco.start()
    assert reco.wait("calendar.asked")["error"] == busy["error"]

    # один ящик молчит: вывод «встречи не было» делать рано
    say["answer"] = {"events": [event("Другой день", now - 40 * 3600)], "missing": ["Exchange"]}
    ask(reco, "calendar", id=folder.name)
    assert not reco.wait("calendar.matched")["found"] and not read(".reco.json").get("calendar_checked"), read(".reco.json")

    say["answer"] = {"events": [event("Обед", began, people=[], link=None), event("Отказ", began, response="declined"),
                                event("Планёрка", began - 120), event("Сверка", began + 300)], "missing": []}
    ask(reco, "calendar", id=folder.name)
    assert reco.wait("calendar.matched", count=2)["found"]
    got = read("meta.json")
    assert got["calendar"]["title"] == "Планёрка" and got["calendar"]["attendees"] == ["Анна Лесная", "v@example.com"], got
    assert got["reco"]["other_event"]["title"] == "Сверка", got
    reco.wait("hook.done")
    assert heard(reco)[0]["event"] == "meeting.updated"

    # созвон начался: тема видна, пока он идёт, и остаётся после
    say["answer"] = {"events": [event("Созвон сейчас", now - 60)], "missing": []}
    reco.send("Записать сейчас")
    live = reco.wait("calendar.matched", count=3)
    assert live["live"] and live["found"], live
    time.sleep(2.5)
    reco.send("Остановить запись")
    reco.wait("call.ended")
    end = time.monotonic() + 5  # строка журнала опережает файл на несколько миллисекунд
    while len(reco.saved()) < 2 and time.monotonic() < end:
        time.sleep(0.01)
    title = [m["calendar"]["title"] for _, m in reco.saved() if m["title"] is None and _.name != folder.name]
    assert title == ["Созвон сейчас"], reco.saved()
    ends = [(q["from"], q["to"]) for q in fake.asked]
    assert all(b - a >= 86_400_000 for a, b in ends), ends
    log = "".join(p.read_text("utf-8") for p in (reco.home / "logs").glob("*.jsonl"))
    assert not re.search("Планёрка|Сверка|Лесная|Созвон сейчас", log), "в журнал попали темы или имена"
    close(reco)
    return "тема, участники и вторая встреча найдены, молчащий ящик не считается ответом, тема видна во время записи"


def journal():
    since = datetime.now().astimezone() - timedelta(minutes=10)
    expected = {"full": (1, "отказал основной"), "stuck": (2, "сервис не принял ключ"), "fetch": (0, "тишины"),
                "interrupted": (1, "обработка оборвалась"), "calendar": (2, "полная тишина")}
    for name, (count, text) in expected.items():
        if not (WORK / name).exists():
            continue
        lines = [f"{kind} {what}" for kind, _, what, _ in analyze.analyze(WORK / name, since, tests=True)[2]]
        # у одной вымышленной встречи нарочно нет meta.json
        lines = [x for x in lines if not x.startswith(analyze.NOTE) and "нет meta.json" not in x]
        # на слабом компьютере расшифровка медленнее цели, и это не ошибка разбора
        lines = [x for x in lines if SLOW == 1 or "расшифрованы за" not in x]
        assert len(lines) == count and all(text in x for x in lines), f"{name}: ждали {count} × {text}, есть {lines}"
    return "отказ сервиса, неверный ключ и падение помощника названы, лишних замечаний нет"


if __name__ == "__main__":
    assert len(list(MODELS.glob("*.gguf"))) >= 3, f"в {MODELS} нет моделей: скачай их в меню Reco или задай RECO_MODELS"
    WORK.mkdir(parents=True, exist_ok=True)
    SOUND = tracks()
    server = ThreadingHTTPServer(("127.0.0.1", 0), Service)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    URL = f"http://127.0.0.1:{server.server_port}"
    # одновременно работают не больше двух помощников по четыре потока
    stages = [{"встреча целиком": full, "неверный ключ": stuck, "правки во время итогов": meanwhile, "запись важнее": interrupted, "календарь": calendar, "хук после сбоя": outlived},
              {"скачивание и хранение": fetch, "знакомые голоса": voices}]
    chosen = sys.argv[1:]
    stages = [{n: c for n, c in s.items() if not chosen or c.__name__ in chosen} for s in stages]
    run(*filter(None, stages), {"разбор журнала": journal})
