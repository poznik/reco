"""Окно под случайными нажатиями: главное окно, настройки, панель и первая настройка, пока идёт запись. Около трёх минут.

    python tools/build.py && python tools/build.py window && python tools/check_window.py [СЦЕНАРИЙ …]

Окно нажимает само себя, см. шаг `wander` в Rehearsal.cs, и стоит за краем экрана. Наружу ничего не уходит: такие кнопки
перечислены в SKIP, а сервис итогов поддельный. `RECO_SEED` задаёт дорогу, `RECO_SECONDS` — сколько нажимать.
Звук и программа созвона подставные, как в check_capture.py.
"""
import json
import os
import pathlib
import re
import subprocess
import sys
import threading
import time
from functools import partial
from http.server import ThreadingHTTPServer

import check_ui
from check_capture import WORK, app, call, meetings, run
from check_processing import Calendar, Service
from check_tray import looks
from check_ui import bin_items, healthy, home, sound, wincal, write

SEED = int(os.environ.get("RECO_SEED") or 1)
SECONDS = int(os.environ.get("RECO_SECONDS") or 45)
# уводит из окна, качает, пишет в систему или запускает чужое
SKIP = ["Скачать", "Запускать вместе", "хук", "Проверить", "Слушать", "Открыть", "Изменить…", "Добавить программу", "Другая программа", "люч",
        "Заменить", "Codex", "Claude", "Anthropic", "DeepSeek", "Amanu", "Папка встреч", "Обновить",
        # настоящие встречи из Amanu и программа, которая держит микрофон за проверочный созвон
        "Перенести", "NVIDIA"]
# и то, что закрывает саму проверку
LEAVE = ["Закрыть", "Свернуть окно", "Развернуть"]
CALLS = ["Стоп", "Не сохранять", "Удалить запись", "Пауза", "Остановить"]
WORDS = ["", " ", "отходы", "а", "🎧 «Планёрка» & <b>\\\"'", "я" * 3000, "Анна", "..\\..\\con", "0", "-5", "99999999999", "1,5", "\tтаб\t", "%s %d {session}"]


def wander(n, first, stops=False):
    """Случайные нажатия, пока идёт созвон. Окно не падает и не замирает, файлы встреч целы, запись цела."""
    exe = app(f"win{n}")
    service = ThreadingHTTPServer(("127.0.0.1", 0), Service)
    threading.Thread(target=service.serve_forever, daemon=True).start()
    talk = {"via": "openai", "url": f"http://127.0.0.1:{service.server_port}/ok", "model": "beta"}
    reco = home(f"win{n}", apps=[exe.name], summary=talk, process=True, know=True)
    fake = call(exe, SECONDS + 15)
    reco.wait("call.started")
    script = reco.home / "шаги.json"
    skip = SKIP + LEAVE + ([] if stops else CALLS)
    write(script, [{"wait": 700}, {"wander": {"seed": SEED * 100 + n, "seconds": SECONDS, "skip": skip, "words": WORDS}}, {"collect": True}])
    ui = subprocess.Popen([check_ui.UI, *first.split(" "), "--home", str(reco.home), "--script", str(script)])
    done, trail = pathlib.Path(f"{script}.done"), pathlib.Path(f"{script}.trail")
    last = lambda: " | ".join(trail.read_text("utf-8-sig").splitlines()[-4:]) if trail.exists() else "нет ни одного нажатия"
    end = time.monotonic() + SECONDS + 30
    try:
        while not done.exists():
            assert ui.poll() is None, f"окно упало с кодом {ui.returncode} после: {last()}"
            assert time.monotonic() < end, f"окно замерло после: {last()}"
            time.sleep(0.1)
        code = ui.wait(15)
    finally:
        ui.kill()
    steps = json.loads(done.read_text("utf-8"))
    walk = next((s for s in steps if "count" in s), steps[-1])
    assert "error" not in walk and code == 0, f"код {code}, {walk.get('error')}, последние: {last()}"
    memory = [int(re.search(r"(\d+) МБ", line)[1]) for line in trail.read_text("utf-8-sig").splitlines()]
    text = f"память по десятым {memory[::max(1, len(memory) // 10)]} МБ, после уборки {steps[-1]['mb']}, нажатий {walk['count']}, разных {walk['names']}, дольше всего {walk['worst_ms']} мс"
    slow = [line for line in trail.read_text("utf-8-sig").splitlines() if int(re.search(r"(\d+) мс$", line)[1]) > 1500]  # пять окон сразу делят один процессор
    healthy(reco)
    state = check_ui.rehearse(reco, {"wait": 1500, "read": True})
    assert len(state[0]["text"]) > 10, f"окно открывается пустым: {state}"
    fake.wait()
    reco.wait("call.ended", 20)
    time.sleep(1)
    whole(reco)
    # всё, что поменяли, переживает перезапуск
    reco.quit()
    reco.start()
    time.sleep(1)
    whole(reco)
    reco.quit()
    service.shutdown()
    bin_items(reco.home, delete=True)
    if not stops:
        lengths = [m["duration_seconds"] for _, m in meetings(reco.home / "meetings") if m.get("process_family") == exe.name]
        assert sum(lengths) >= SECONDS, f"{text}: запись порвалась, {lengths}"
    assert not slow, f"{text}: окно не отвечало: {slow[:5]}"
    return text


def whole(reco):
    """Каждый файл встреч читается, забытых меток и временных файлов нет, настройки целы, ошибок в журнале нет."""
    root = reco.home / "meetings"
    spoils = []
    for d in root.iterdir():
        if d.name.startswith("."):
            continue
        for p in d.iterdir():
            if p.suffix == ".tmp" or p.name == ".recording.json":
                spoils.append(f"{d.name}/{p.name}")
            elif p.suffix == ".json":
                json.loads(p.read_text("utf-8"))
        if not (d / "meta.json").exists():
            spoils.append(f"{d.name}: нет meta.json")
    json.loads((reco.home / "settings.json").read_text("utf-8"))
    assert not spoils, spoils
    errors = [(e["ev"], e["d"]) for e in reco.events() if e["lvl"] == "error"
              # у части вымышленных встреч звук нарочно пустой, их Reco делить отказывается
              and "звук этой встречи повреждён" not in e["d"].get("text", "")]
    assert not errors, errors[:5]


def many():
    """5000 встреч и расшифровка на три часа: окно открывается, ищет и листает, не замирая."""
    def dress(reco):
        root = reco.home / "meetings"
        words = "сборка релиз проверка договор отходы смета график поставка звонок решение".split()
        for i in range(5000):
            day, minute = divmod(i, 20)
            started = time.localtime(time.time() - 86_400 * (day + 40) - minute * 1500)
            folder = root / time.strftime("%Y.%m.%d-%H%M", started)
            if folder.exists():
                continue
            folder.mkdir()
            write(folder / "meta.json", {"started": time.strftime("%Y-%m-%dT%H:%M:00.000+04:00", started), "duration_seconds": 900, "title": f"Встреча {i}: {words[i % 10]}",
                                         "process_family": "peregovorka.exe", "trigger": "mic-activity", "reco": {}})
            lines = 4500 if i == 0 else 40
            write(folder / "transcript.json", {"model": "gigaam-v4", "segments": [
                {"start_ms": k * 2400, "end_ms": k * 2400 + 2000, "speaker": "me" if k % 3 else "them", "voice": 1 + k % 4, "text": f"Реплика {k} про {words[(i + k) % 10]} и {words[k * 7 % 10]}"} for k in range(lines)]})
            if i == 0:
                write(folder / "meta.json", {"started": time.strftime("%Y-%m-%dT%H:%M:00.000+04:00", started), "duration_seconds": 10_800, "title": "Три часа", "process_family": "peregovorka.exe", "reco": {}})
                sound(folder, 10_800, .001)
                reco.long = folder.name
    reco = home("many", dress=dress)
    count = sum(d.is_dir() for d in (reco.home / "meetings").iterdir())
    script = reco.home / "шаги.json"
    write(script, [{"until": "Сегодня"}, {"open": f"--meeting {reco.long}"}, {"until": "Реплика 1 про"}, {"wait": 2500}, {"search": "Реплика 4400 про"}, {"wait": 1500}, {"search": "договор"}, {"wait": 1500}, {"search": ""}, {"wait": 2500},
                   {"wander": {"seed": SEED, "seconds": 25, "skip": SKIP + LEAVE, "words": ["договор", "сме", "нет такого", "Реплика 44"]}}, {"collect": True}])
    begun = time.monotonic()
    ui = subprocess.Popen([check_ui.UI, "--main", "--home", str(reco.home), "--script", str(script)])
    done, most = pathlib.Path(f"{script}.done"), 0
    ask = f"$p = Get-Process -Id {ui.pid}; [int]($p.WorkingSet64/1MB)"
    try:
        while not done.exists():
            assert ui.poll() is None, f"окно упало с кодом {ui.returncode}"
            assert time.monotonic() - begun < 100, "окно не закончило за 100 с"
            most = max(most, int(subprocess.run(["powershell", "-NoProfile", "-Command", ask], capture_output=True, text=True).stdout or 0))
        ui.wait(15)
    finally:
        ui.kill()
    steps = json.loads(done.read_text("utf-8"))
    bad = [s["error"] for s in steps if "error" in s]
    opened = reco.events("window.opened")[0]["d"]["ms"]
    trail = pathlib.Path(f"{script}.trail").read_text("utf-8-sig").splitlines()
    slow = [line for line in trail if int(re.search(r"(\d+) мс$", line)[1]) > 700]
    text = f"встреч {count}, окно открылось за {opened} мс, память до {most} МБ, нажатий {steps[-2].get('count')}, дольше всего {steps[-2].get('worst_ms')} мс"
    text += f", по шагам {[s['mb'] for s in steps]}"
    healthy(reco)
    reco.quit()
    bin_items(reco.home, delete=True)
    # до случайных нажатий: от них память растёт на любом числе встреч
    still = steps[-3]["mb"][0]
    assert not bad and not slow and still < 240 and opened < 2000, f"{text}, {bad}, {slow[:5]}"
    return text


def closing():
    """Окно закрывают посреди деления, посреди удаления со включённым звуком и сразу после правки: файлы целы, сделанное не теряется."""
    reco = home("closing", pair="glued")
    root, m = reco.home / "meetings", reco.names
    ids = lambda: sorted(d.name for d in root.iterdir() if not d.name.startswith("."))
    before = ids()
    check_ui.rehearse(reco, {"size": [1240, 860], "until": "Сегодня"}, {"open": f"--meeting {m['m21']}", "until": "Тогда заказ"}, {"press": "Ещё", "wait": 300}, {"press": "Разделить здесь…", "until": "Заканчивается так"},
                      {"press": "Разделить"})
    time.sleep(3)
    parted = ids()
    whole(reco)
    # недоделанное заканчивает или отменяет сам Reco после перезапуска
    reco.quit()
    reco.start()
    time.sleep(2)
    settled = ids()
    whole(reco)
    assert len(settled) - len(before) in (0, 1) and settled == parted, (before, parted, settled)
    assert not list((root / ".undo").glob("*")) if (root / ".undo").exists() else True, "деление не закончено и после перезапуска"
    # звук играет, а встречу удаляют
    check_ui.rehearse(reco, {"until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "until": "0:00 из"}, {"press": "Слушать (Ctrl+Пробел)", "wait": 1200}, {"press": "Ещё", "wait": 300},
                      {"press": "Удалить в корзину", "wait": 300})
    time.sleep(1.5)
    assert m["m03"] not in ids(), "играющая встреча не удалилась"
    # тему набрали и закрыли окно, не нажимая Enter
    check_ui.rehearse(reco, {"open": f"--meeting {m['m05']}", "wait": 1500}, {"press": "Изменить тему"}, {"fill": ["Тема встречи", "Набрано перед закрытием"]})
    time.sleep(1)
    title = json.loads((root / m["m05"] / "meta.json").read_text("utf-8"))["title"]
    whole(reco)
    reco.quit()
    bin_items(reco.home, delete=True)
    assert title == "Набрано перед закрытием", title
    return f"встреч было {len(before)}, после деления {len(parted)}, удаление под звуком и набранная тема на месте"


def double():
    """Второе нажатие, пока открывается или открыт диалог: такой же второй не появляется, другой ждёт первого."""
    reco = home("double")
    add, other = {"press": "Добавить программу…"}, {"press": "Добавить хук…"}
    shot = check_ui.rehearse(
        reco, {"size": [1240, 860], "until": "Сегодня"}, {"open": "--settings apps", "until": "Добавить программу…"}, add, add, add, {"open": "--settings hooks", "wait": 0}, other,
        {"wait": 2500, "read": True}, {"press": "Отмена", "wait": 900, "read": True}, {"press": "Отмена", "wait": 900, "read": True})
    whole(reco)
    reco.quit()
    # второй список программ ещё читается, когда открывается вопрос о хуке, поэтому порядок любой
    seen = [[t for t, mark in (("программа", "Название программы"), ("хук", "Новый хук")) if any(mark in w for w in s["text"])] for s in shot]
    assert sorted(map(len, seen)) == [0, 1, 1] and not seen[2] and seen[0] != seen[1], seen
    return "три нажатия «Добавить программу» — один диалог, второй вопрос дождался очереди"


def killed():
    """Окно убито посреди деления: Reco и встречи целы, новое окно открывается, начатое доводит до конца сам Reco."""
    reco = home("killed", pair="glued")
    root = reco.home / "meetings"
    ids = lambda: sorted(d.name for d in root.iterdir() if not d.name.startswith("."))
    before, script = ids(), reco.home / "шаги.json"
    write(script, [{"size": [1240, 860], "until": "Сегодня"}, {"open": f"--meeting {reco.names['m21']}", "until": "Тогда заказ"}, {"press": "Ещё", "wait": 300},
                   {"press": "Разделить здесь…", "until": "Заканчивается так"}, {"press": "Разделить"}, {"wait": 9000}])
    ui = subprocess.Popen([check_ui.UI, "--main", "--home", str(reco.home), "--script", str(script)])
    end = time.monotonic() + 40
    try:
        while not (root / ".undo").exists():
            assert ui.poll() is None and time.monotonic() < end, f"до деления не дошло, код {ui.poll()}"
            time.sleep(0.002)
    finally:
        ui.kill()
    time.sleep(1.5)
    parted = ids()
    whole(reco)
    shot = check_ui.rehearse(reco, {"until": "Сегодня", "wait": 500, "read": True})
    reco.quit()
    reco.start()
    time.sleep(2)
    settled = ids()
    whole(reco)
    reco.quit()
    left = [p.name for p in (root / ".undo").glob("*")] if (root / ".undo").exists() else []
    bin_items(reco.home, delete=True)
    assert len(parted) == len(before) + 1 and settled == parted and not left and shot, (before, parted, settled, left)
    return "деление закончено без окна, прежняя запись в корзине, новое окно открылось"


def agree():
    """Меню, канал, виджет, панель и окно говорят об одном и том же в одно и то же время."""
    exe = app("agree")
    reco = home("agree", apps=[exe.name])

    def told(sign, tip, panel, window=None, folder=None):
        looks(reco, sign)
        reco.menu()
        said = reco.events("menu.shown")[-1]["d"]["tip"]
        assert said.startswith(tip), f"{sign}: подсказка «{said}»"
        read = "\n".join(check_ui.rehearse(reco, {"wait": 1200, "read": True}, first="--panel 1500,1000")[0]["text"])
        assert panel in read, f"{sign}: в панели нет «{panel}»: {read[:300]}"
        if window:
            read = "\n".join(check_ui.rehearse(reco, {"until": window, "read": True}, first=f"--meeting {folder}")[0]["text"])
        return said

    told("wait", "Reco ждёт созвон", "Жду созвон")
    fake = call(exe, 26)
    folder = reco.wait("call.started")["folder"]
    told("rec", "Reco пишет: ", "Пауза", "Расшифровка начнётся после созвона", folder)
    assert len(check_ui.ask(reco, "state")["calls"]) == 1
    reco.send("Пауза")
    told("paused", "Reco пауза: ", "на паузе", "Пауза, ", folder)
    reco.send("Продолжить")
    looks(reco, "rec")
    reco.send("Остановить")
    looks(reco, "wait")
    assert not check_ui.ask(reco, "state")["calls"], "запись остановлена, а канал её показывает"
    fake.wait()
    reco.wait("call.ended")
    time.sleep(1)
    reco.send("30 минут")
    until = told("wait", "Reco не записывает до ", "Не записываю до ").split("до ")[1]
    read = "\n".join(check_ui.rehearse(reco, {"wait": 1200, "read": True}, first="--panel 1500,1000")[0]["text"])
    assert f"Не записываю до {until}" in read, f"меню говорит «{until}», панель — {read[:200]}"
    whole(reco)
    reco.quit()
    return "ожидание, запись, пауза и тихие часы названы одинаково в пяти местах"


def offline():
    """Первая настройка без сети: причина названа, скачивание можно повторить, остальное настраивается."""
    reco = home("offline", process=True)
    reco.quit()
    reco.env = {"HTTPS_PROXY": "http://127.0.0.1:9", "HTTP_PROXY": "http://127.0.0.1:9", "ALL_PROXY": "http://127.0.0.1:9"}
    reco.start()
    shot = check_ui.rehearse(reco, {"size": [1100, 760], "until": "Какие программы записывать"}, {"press": "Далее", "until": "Чем расшифровывать"}, {"press": "Скачать и продолжить", "until": "Шаг 3 из 4"},
                             {"press": "Назад", "wait": 6000, "read": True}, {"press": "Далее", "until": "Шаг 3 из 4"}, {"press": "Без итогов", "wait": 200}, {"press": "Далее", "until": "Шаг 4 из 4"},
                             {"press": "Готово", "wait": 1500, "read": True}, first="--setup")
    work = check_ui.ask(reco, "state")["work"]["fetch"]
    got = sum(p.stat().st_size for p in (reco.home / "models").glob("*")) if (reco.home / "models").exists() else 0
    reco.quit()
    text = f"скачано {got} байт, состояние {work}, на экране: {shot[0]['text'][-6:]} и {shot[1]['text'][:8]}"
    assert got < 1_000_000, f"проверка вышла в сеть: {text}"
    assert work["failed"] or any("прервалось" in w for w in shot[0]["text"]), f"о неудаче не сказано: {text}"
    return text


def steady(kind):
    """Одни и те же экраны по кругу: после разгона и уборки память окна не растёт."""
    reco = home(f"steady-{kind}", know=True, dress=check_ui.heard if kind == "человек" else None)
    m = reco.names
    round_ = {
        "встречи": [{"open": f"--meeting {m[n]}", "wait": 150} for n in ("m03", "m05", "m03", "m05")],
        "настройки": [{"open": f"--settings {n}", "wait": 120} for n in ("apps", "sound", "text", "voices", "keep", "hooks", "updates")],
        "человек": [step for name in ("Марина Осокина", "Тимур Бережной") for step in (
            {"open": "--settings voices", "until": name}, {"press": f"Реплики: {name}", "until": "Нажми на реплику"}, {"fill": ["Слова из реплик", "а"], "wait": 100})],
        "меню": [step for _ in range(4) for step in ({"press": "Ещё", "wait": 150}, {"press": "Копировать итоги", "wait": 100})],
        "поиск": [{"search": w, "wait": 250} for w in ("отходы", "", "а", "")]}[kind]
    first = [{"size": [1240, 860], "until": "Сегодня"}, {"open": f"--meeting {m['m03']}", "wait": 500}]
    script = reco.home / "шаги.json"
    write(script, first + [step for _ in range(8) for step in (*round_ * 3, {"collect": True})])
    ui = subprocess.Popen([check_ui.UI, "--main", "--home", str(reco.home), "--script", str(script)])
    done = pathlib.Path(f"{script}.done")
    try:
        while not done.exists():
            assert ui.poll() is None, f"окно упало с кодом {ui.returncode}"
            time.sleep(0.1)
        ui.wait(15)
    finally:
        ui.kill()
    steps = json.loads(done.read_text("utf-8"))
    bad = [s["error"] for s in steps if "error" in s]
    after = [s["mb"][0] for s in steps if "collect" in s["step"]]
    reco.quit()
    text = f"после каждых трёх кругов {after} МБ"
    assert not bad and after[-1] - after[2] < 12, f"{text}, {bad}"
    return text


def fits(width, height):
    """Ни одна подпись не срезана на этом размере. Темы, имена и фразы встреч сокращаются многоточием намеренно."""
    reco = home(f"fits{width}", pair="glued", know=True)
    pages = [("записи", {"until": "Сегодня", "wait": 500}), *(
        (name, {"open": f"--meeting {reco.names[name]}", "wait": 900}) for name in ("m03", "m05", "m21")), *(
        (name, {"open": f"--settings {name}", "wait": 700}) for name in ("apps", "sound", "text", "voices", "keep", "hooks", "updates"))]
    shot = check_ui.rehearse(reco, {"size": [width, height], "wait": 300}, *({**step, "cut": True} for _, step in pages))
    own = " ".join(p.read_text("utf-8") for p in (reco.home / "meetings").rglob("*") if p.suffix in (".json", ".md"))
    reco.quit()
    # строка из встречи целиком или собранная из её частей
    data = lambda text: all(part.strip() in own for part in re.split(r"[,:«»]", text))
    bad = {name: sorted({c for c in s["cut"] if not data(c.split(": ", 1)[1])}) for (name, _), s in zip(pages, shot)}
    bad = {name: cut for name, cut in bad.items() if cut}
    assert not bad, bad
    return f"{len(pages)} экранов, лишнего не срезано"


SIZES = {f"размер {w}×{h}": partial(fits, w, h) for w, h in ((520, 640), (760, 600), (1100, 760), (1440, 900))}
STEADY = {f"память, {k}": partial(steady, k) for k in ("встречи", "настройки", "человек", "меню", "поиск")}
WALKS = {f"{name} {n}": partial(wander, n + 10 * k, first, stops) for k, (name, first, stops) in enumerate([
    ("окно", "--main", False), ("окно и запись", "--main", True), ("настройки", "--settings", False), ("панель", "--panel 1500,1000", True),
    ("первая настройка", "--setup", False)]) for n in range(1, 1 + int(os.environ.get("RECO_WALKS") or 1))}

if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    Calendar(wincal)
    run(WALKS, STEADY, {**SIZES, "закрытие посреди дела": closing, "диалог поверх диалога": double, "окно убито": killed, "все говорят одно": agree, "без сети": offline}, {"пять тысяч встреч": many})
