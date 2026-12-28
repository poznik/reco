"""Разбор работы Reco за последние дни: сбои, потери звука, нелогичности.

    python tools/analyze.py [--days 3] [--dir ПАПКА] [--tests] [--names [ПАПКА_ВСТРЕЧИ]]

Читает журнал ПАПКА/logs/reco-ГГГГ-ММ-ДД.jsonl и папки встреч. Ничего не меняет, звук не слушает.
События и правила описаны в docs/03-LOGS.md. Нужен только Python 3.11+.
"""
import argparse
import json
import pathlib
import re
import subprocess
import sys
from collections import Counter, defaultdict
from datetime import datetime, timedelta

BAD, ODD, NOTE = "СБОЙ", "СТРАННО", "К СВЕДЕНИЮ"
PULSE = timedelta(minutes=10)
ERRORS = {"app.panic": "программа упала", "app.failed": "программа завершилась с ошибкой", "journal.full": "журнал переполнен",
          "mic.scan_failed": "не удалось узнать, кто держит микрофон", "call.start_failed": "запись не началась",
          "call.failed": "запись прервалась ошибкой", "call.split_failed": "две встречи подряд остались одной записью",
          "call.cut_failed": "прежняя запись не обрезана на стыке встреч", "app.engine_failed": "автозапись остановилась с ошибкой",
          "app.quit_timeout": "запись не успела закрыться при выходе", "recording.recover_failed": "прерванная запись не восстановлена",
          "settings.broken": "файл настроек испорчен и отложен", "settings.save_failed": "настройки не сохранились",
          "disk.low": "мало места на диске", "audio.delete_failed": "старый звук не удалился",
          "process.mark_failed": "состояние обработки не записалось в папку встречи",
          "name.note_failed": "причина выбора названия не записалась в папку встречи",
          "call.topic_failed": "тема из окна не записалась в папку встречи",
          "settings.folder": "папка встреч недоступна", "calendar.save_failed": "встреча из календаря не записалась",
          "meeting.draft_failed": "тема не попала в запись", "meeting.not_moved": "встреча не переехала в новую папку",
          "meeting.swap_failed": "встреча не разделилась или не объединилась, прежние файлы на месте",
          "meeting.undo_failed": "деление или объединение не отменилось, прежние файлы в папке .undo",
          "meeting.swap_broken": "деление или объединение оборвалось на середине, прежние встречи возвращены",
          "meeting.settle_failed": "прежняя запись после деления или объединения не убралась в корзину",
          "window.no_channel": "окно не может связаться с Reco",
          "app.no_window": "рядом с программой нет окна"}
# почему встреча названа так
SOURCES = {"own": "имя от человека", "calendar": "событие календаря", "window": "тема окна", "none": "без названия", None: "?"}
WHY = {"time": "подошло по времени", "topic": "похоже на тему окна", "window": "тема стоит в окне созвона", "dropped": "тема из окна оказалась ошибкой",
       "alien": "на тему окна не похоже ни одно событие", "none": "ничего не подошло", "only": "годился один заголовок",
       "longest": "висел дольше других", "unclear": "не понять, какое окно главное", "early": "выбирать было рано"}
# почему вариант взят или отвергнут
VARIANT = {"chosen": "ВЫБРАН", "second": "предложен вторым", "hint": "предложен как подсказка", "after": "появился после конца", "start": "только в первые секунды",
           "main": "главное окно", "usual": "бывает на каждом созвоне", "service": "всплывающее окно", "brief": "мелькнул", "shorter": "висел меньше выбранного",
           "unclear": "не понять, чьё окно", "program": "имя программы", "empty": "общие слова", "link": "ссылка", "room": "имя комнаты",
           "calendar": "календарь не выбран", "all_day": "на весь день", "declined": "отклонено", "cancelled": "отменено", "time": "другое время",
           "weak": "слабо подходит", "topic": "не похоже на тему окна", "twin": "та же встреча в другом календаре", "worse": "есть лучше"}
STAGES = {"text": "расшифровка", "voices": "узнавание голосов", "summary": "итоги"}


class Event:
    def __init__(self, raw, where):
        self.t, self.run, self.level = datetime.fromisoformat(raw["t"]), raw["run"], raw["lvl"]
        self.name, self.d, self.where = raw["ev"], raw["d"], where


def load(folder, since):
    events, broken = [], []
    for path in sorted((folder / "logs").glob("reco-*.jsonl")):
        if path.stem[5:] < since.date().isoformat():
            continue
        for n, line in enumerate(path.read_text("utf-8", errors="replace").splitlines(), 1):
            try:
                event = Event(json.loads(line), f"{path.name}:{n}")
            except (ValueError, KeyError, TypeError):
                broken.append(f"{path.name}:{n}")
                continue
            if event.t >= since:
                events.append(event)
    return events, broken


def running(run):
    """Жив ли процесс этого запуска."""
    pid = run.rsplit("-", 1)[-1]
    try:
        out = subprocess.run(["tasklist", "/FI", f"PID eq {pid}", "/FO", "CSV", "/NH"], capture_output=True, timeout=20).stdout
    except (OSError, subprocess.TimeoutExpired):
        return False
    return b'"reco' in out.lower()


class Run:
    def __init__(self, events, alive):
        self.events, self.alive = events, alive
        self.start = next((e for e in events if e.name == "app.started"), None)
        self.stop = next((e for e in events if e.name == "app.stopped"), None)
        self.about = self.start.d if self.start else {}
        self.calls, self.skips = [], []
        current = {}
        for e in events:
            if e.name == "call.started":
                call = Call(e)
                self.calls.append(call)
                current[e.d["app"]] = call
            elif e.name == "call.ended":
                # имя удалённой папки достаётся следующей записи той же минуты
                call = next((c for c in reversed(self.calls) if c.folder == e.d["folder"] and not c.end), None)
                if call:
                    call.end = e
                    current = {a: c for a, c in current.items() if c is not call}
            elif e.name == "call.failed":
                call = current.pop(e.d["app"], None)
                if call:
                    call.failed = True
            elif e.name == "call.skipped":
                self.skips.append([e.d["app"], e.t, None])
            elif e.name == "call.skip_ended":
                for skip in self.skips:
                    if skip[0] == e.d["app"] and not skip[2]:
                        skip[2] = e.t
            elif e.name.startswith(("capture.", "recorder.", "call.")):
                # события захвата не называют программу: при двух созвонах сразу относим к обоим
                for call in ([current[e.d["app"]]] if e.d.get("app") in current else current.values()):
                    call.events.append(e)


class Call:
    def __init__(self, start):
        self.start, self.end, self.events, self.failed = start, None, [], False
        self.app, self.folder = start.d["app"], start.d["folder"]

    def of(self, name, **match):
        return [e for e in self.events if e.name == name and all(e.d.get(k) == v for k, v in match.items())]


class Report:
    def __init__(self):
        self.found = []

    def add(self, kind, event, text):
        self.found.append((kind, event.t if event else None, text, event.where if event else ""))


def secs(ms):
    return f"{ms / 1000:.1f} с"


def check_run(run, now, report):
    events = run.events
    if run.start and not run.stop and not run.alive:
        report.add(BAD, events[-1], "Reco перестал работать без нормальной остановки: сбой, снятие процесса или отключение питания")
    # версия 0.1.9 писала отметку «жив» только в подробный журнал
    marked = any(e.name == "app.alive" for e in events)
    for a, b in zip(events, events[1:]):
        if b.t - a.t <= PULSE + timedelta(minutes=2) or b.name == "system.slept":
            continue
        if not marked:
            report.add(NOTE, b, "отметок «жив» в журнале нет: зависание, утечку и расход в ожидании по нему не увидеть")
            break
        report.add(ODD, b, f"в журнале тишина {(b.t - a.t).total_seconds() / 60:.0f} минут, а отметка должна быть каждые 10")
    for e in events:
        if e.name in ERRORS:
            report.add(BAD, e, f"{ERRORS[e.name]}: {e.d.get('app', '')} {e.d.get('text', '')}".rstrip())
        elif e.name == "window.failed" and e.level == "error":
            # одно предупреждение значит, что окно ушло, не дождавшись соединения
            report.add(BAD, e, f"сбой связи с окном: {e.d.get('text', '')}")
        elif e.name == "system.slept" and e.d["calls"]:
            report.add(ODD, e, f"компьютер спал {secs(e.d['ms'])} во время записи")
        elif e.name == "call.slept":
            report.add(NOTE, e, f"{e.d['app']}: компьютер спал {secs(e.d['gap_ms'])}, встреча закончена на этом месте")
        elif e.name == "mic.missed":
            if e.d["came"]:
                report.add(ODD, e, f"о микрофоне узнали только при сверке, до 10 с встречи могло пропасть: {', '.join(e.d['came'])}")
            if e.d["blind"]:
                report.add(ODD, e, "подписки на микрофоны ослепли и созданы заново")
        elif e.name == "recording.recovered":
            report.add(NOTE, e, f"восстановлена оборванная запись {e.d['folder']}")
    # звук при этом не теряется, запись только закрывается на пару секунд позже
    held = [e for e in events if e.name == "mic.missed" and e.d["gone"] and not e.d["came"] and not e.d["blind"]]
    if held:
        report.add(NOTE, held[0], f"Windows промолчала об отпущенном микрофоне, раз: {len(held)}, сверка нашла это сама")
    refused = [e for e in events if e.name == "window.failed" and e.level == "warn"]
    if len(refused) > 5:
        report.add(ODD, refused[0], f"окно не смогло соединиться с Reco, раз: {len(refused)}, последний: {refused[-1].d.get('text', '')}")
    unsure = [e for e in events if e.name == "call.seam" and not e.d["next"] and e.d["by"] == "nothing"]
    if unsure:
        report.add(NOTE, unsure[0], f"микрофон отпускали и занимали снова, а по окнам и календарю не понять, та же ли это встреча, раз: {len(unsure)}. Запись осталась одной")
    # выбранная программа заняла микрофон, а записи нет
    for e in events:
        if e.name != "mic.users":
            continue
        for user in e.d["list"]:
            started = any(c.app == user["app"] and c.start.t <= e.t + timedelta(seconds=5)
                          and (not c.end or c.end.t >= e.t - timedelta(seconds=5)) for c in run.calls)
            # созвон просили не записывать
            asked = any(app == user["app"] and a <= e.t + timedelta(seconds=5) and (not b or b >= e.t - timedelta(seconds=5))
                        for app, a, b in run.skips)
            if user["wanted"] and not started and not asked:
                report.add(BAD, e, f"созвон не записан: {user['app']} занял микрофон, запись не началась")
    alive = [e for e in events if e.name == "app.alive"]
    for a, b in zip(alive, alive[1:]):
        share = (b.d["cpu_ms"] - a.d["cpu_ms"]) / max(1, (b.t - a.t).total_seconds()) / 10
        if not a.d["calls"] and not b.d["calls"] and share > 0.5 and not any(a.t < c.start.t < b.t for c in run.calls):
            report.add(ODD, b, f"в ожидании расходуется {share:.1f} % ядра, цель около 0")
    idle = [e for e in alive if not e.d["calls"]]
    big = [e for e in idle if e.d["in_ram_mb"] > 15]
    if big:
        worst = max(e.d["in_ram_mb"] for e in big)
        report.add(ODD, big[0], f"в ожидании занято до {worst:.0f} МБ, цель 15, отметок: {len(big)}")
    # память после созвона возвращается не вся, поэтому рост ищем между созвонами
    quiet, start = [], None
    for a, b in zip(alive, alive[1:]):
        if a.d["calls"] or b.d["calls"] or any(a.t < c.start.t < b.t for c in run.calls):
            start = None
            continue
        start = start or a
        quiet.append((start, b))
    if quiet:
        a, b = max(quiet, key=lambda pair: pair[1].d.get("private_mb", 0) - pair[0].d.get("private_mb", 0))
        grown, hours = b.d.get("private_mb", 0) - a.d.get("private_mb", 0), (b.t - a.t).total_seconds() / 3600
        if grown > 3 and hours >= 1:
            report.add(BAD, a, f"утечка: в ожидании память выросла на {grown:.1f} МБ за {hours:.1f} ч, {grown / hours:.1f} МБ в час")


def check_windows(windows, alive, report):
    """Окно работает отдельной программой, у него свой запуск. Второе не открывается, пока живо первое."""
    for name, events in windows.items():
        first, last = events[0], next((e for e in events if e.name == "window.closed"), None)
        for e in events:
            if e.level == "error":
                what = " ".join(str(e.d[k]) for k in ("what", "folder", "kind", "at") if e.d.get(k))
                report.add(BAD, e, f"ошибка в окне: {what}: {e.d.get('text', '')}")
        if first.name == "window.opened" and first.d.get("ms", 0) > 2_000:
            report.add(ODD, first, f"окно открывалось {secs(first.d['ms'])}")
        if not last and not alive(name):
            report.add(BAD, events[-1], "окно закрылось само: сбой или снятие процесса")
        elif last and last.d.get("peak_mb", 0) > 350:
            report.add(ODD, last, f"окно занимало {last.d['peak_mb']} МБ")


def check_calendar(runs, report):
    asked = sorted((e for r in runs for e in r.events if e.name == "calendar.asked"), key=lambda e: e.t)
    good = max((e.t for e in asked if not e.d.get("error")), default=None)
    bad = [e for e in asked if e.d.get("error") and (not good or e.t > good)]
    if len(bad) > 2 and bad[-1].t - bad[0].t > timedelta(hours=3):
        report.add(ODD, bad[0], f"календарь не отвечает {(bad[-1].t - bad[0].t).total_seconds() / 3600:.0f} ч: {bad[-1].d['error']}")


def lost(call):
    """Настоящие потери: разрыв, перед которым устройство не замолкало само."""
    silent, gaps = set(), []
    for e in call.events:
        if e.name == "capture.packets":
            (silent.discard if e.d["coming"] else silent.add)(e.d["track"])
        elif e.name == "capture.gap" and e.d["filled_ms"] >= 100:
            before = [p for p in call.of("capture.packets", track=e.d["track"]) if p.t <= e.t and not p.d["coming"]]
            if e.d["track"] not in silent and not (before and (e.t - before[-1].t).total_seconds() < e.d["filled_ms"] / 1000 + 2):
                gaps.append(e)
    return gaps


def check_call(call, run, report):
    end, what = call.end, f"{call.app}, {call.folder}"
    if not end:
        if not run.alive and not call.failed:
            report.add(BAD, call.start, f"{what}: запись началась и не закрылась")
        return
    d, minutes = end.d, end.d["duration_ms"] / 60_000
    details = d.get("details") or {}
    if not d["keep"]:
        why = "не сохранена по просьбе" if d["reason"] == "discarded" else "короткая запись удалена"
        report.add(NOTE, end, f"{what}: {why}, {secs(d['duration_ms'])}")
        return
    gaps = lost(call)
    # после версии 0.1.9 дыры в захвате программы закрывает звук устройства, это уже не потеря
    patched = (details.get("call") or {}).get("patched_ms")
    if patched is not None:
        gaps = [e for e in gaps if e.d["track"] != "app"]
        if patched >= 1_000:
            report.add(NOTE, end, f"{what}: Windows не отдавала звук программы {secs(patched)}, закрыто звуком устройства")
    for track in sorted({e.d["track"] for e in gaps}):
        own = [e for e in gaps if e.d["track"] == track]
        total, first = sum(e.d["filled_ms"] for e in own), own[0]
        moments = ", ".join(f"{e.t:%H:%M:%S} {secs(e.d['filled_ms'])}" for e in own[:5])
        report.add(BAD, first, f"{what}: потеряно {secs(total)} дорожки {track}, разрывов {len(own)}: {moments}")
    slow = call.of("recorder.slow")
    for reason, name in ("disk", "диск"), ("windows", "ответ Windows о громкости"):
        own = [e for e in slow if e.d["what"] == reason]
        if own:
            worst = max(own, key=lambda e: e.d["ms"])
            report.add(ODD, worst, f"{what}: запись ждала {name}, раз: {len(own)}, дольше всего {secs(worst.d['ms'])}")
    failed = call.of("capture.failed")
    for (track, code), n in Counter((e.d["track"], e.d["code"]) for e in failed).items():
        first = next(e for e in failed if (e.d["track"], e.d["code"]) == (track, code))
        report.add(BAD if n > 2 else ODD, first, f"{what}: захват {track} не работал, ошибка {code} {first.d['text']}, раз: {n}")
    for e in call.of("capture.opened"):
        if e.d["took_ms"] > 1_500:
            report.add(ODD, e, f"{what}: устройство {e.d['device']} открывалось {secs(e.d['took_ms'])}")
    moves = call.of("call.output")
    back = [b for a, b in zip(moves, moves[1:]) if (b.t - a.t).total_seconds() < 5]
    if back:
        report.add(ODD, back[0], f"{what}: запись прыгала между устройствами вывода, раз: {len(back)}, на каждом переходе теряется до 0,2 с")
    for e in moves:
        # новое устройство видно и без события, но только когда программа на нём уже прозвучала
        if e.d["noticed"] != "event" and (e.t - call.start.t).total_seconds() > 5:
            report.add(ODD, e, f"{what}: переход на «{e.d['to']}» замечен только по звуку, до 5 с голосов могли пропасть")
    for text in details.get("warnings", []):
        report.add(ODD, end, f"{what}: {text}")
    heard = details.get("heard_seconds") or {}
    if heard.get("app", 0) - heard.get("call", 0) > max(5, 0.1 * heard.get("app", 0)):
        report.add(BAD, end, f"{what}: программа звучала {heard['app']} с, а на дорожке звук только {heard['call']} с")
    if minutes >= 5 and heard.get("mic") == 0:
        report.add(NOTE, end, f"{what}: в твоём микрофоне ни одной секунды звука за {minutes:.0f} минут")
    # дорожка пишется с отставанием до 2 с, поэтому одна пустая строка уровней ещё не провал
    levels, hole = call.of("call.levels"), []
    for e in levels + [None]:
        if e and not e.d.get("paused") and (e.d["app_db"] or -99) > -50 and (e.d["call_db"] or -99) < -70:
            hole.append(e)
            continue
        if len(hole) >= 2:
            report.add(BAD, hole[0], f"{what}: {len(hole) * 10} с программа звучала, а дорожка собеседников пустая")
        hole = []
    for e in call.of("call.slipped"):
        report.add(NOTE, e, f"{what}: окно созвона сменилось, а микрофон не отпускали. Возможно, в записи две встречи")
    for e in call.of("call.seam", next=True):
        if e.d["late_ms"] > 60_000:
            report.add(ODD, e, f"{what}: следующую встречу узнали только через {secs(e.d['late_ms'])}")
    limit = run.about.get("tail_ms", 20_000) + 5_000
    if d["reason"] == "call-ended" and d["tail_ms"] > limit:
        report.add(ODD, end, f"{what}: запись закрыта через {secs(d['tail_ms'])} после конца, ожидалось до {secs(limit)}")
    if len(levels) > 1:
        a, b = levels[0], levels[-1]
        share = (b.d["cpu_ms"] - a.d["cpu_ms"]) / max(1, (b.t - a.t).total_seconds()) / 10
        if share > 5:
            report.add(ODD, b, f"{what}: при записи {share:.1f} % ядра, цель до 5")
        if b.d["in_ram_mb"] > 40 or b.d["private_mb"] - a.d["private_mb"] > 10:
            report.add(ODD, b, f"{what}: память {a.d['private_mb']:.0f} → {b.d['private_mb']:.0f} МБ, в ОЗУ {b.d['in_ram_mb']:.0f}")
    away = None
    for e in call.of("call.mic") + [end]:
        if e is not end and not e.d["held"]:
            away = e
        elif away:
            if (e.t - away.t).total_seconds() > 300 + d["tail_ms"] / 1000:
                report.add(NOTE, away, f"{what}: микрофон отпущен {(e.t - away.t).total_seconds() / 60:.0f} минут, запись продолжалась")
            away = None


def check_between(calls, report):
    last = {}
    for call in sorted(calls, key=lambda c: c.start.t):
        before = last.get(call.app)
        if before and before.end and before.end.d["reason"] not in ("manual", "discarded", "shutdown", "next-call"):
            pause = (call.start.t - before.end.t).total_seconds()
            if 0 <= pause < 120:
                report.add(ODD, call.start, f"{call.app}: новая запись через {pause:.0f} с после {before.folder}, похоже на одну встречу из двух частей")
        last[call.app] = call
        for e in call.of("call.seam", next=True):
            by = {"title": "по окну", "calendar": "по календарю", "user": "по просьбе не сохранять"}[e.d["by"]]
            report.add(NOTE, e, f"{call.app}: следующая встреча началась через {secs(e.d['start_ms'] - e.d['end_ms'])} после {call.folder}, записи разделены {by}")


def check_names(events, report):
    """Человек поправил название, которое выбрал Reco, или оно сменилось посреди записи."""
    auto, told = {}, set()
    for e in events:
        folder = e.d.get("folder")
        if e.name == "name.chosen":
            if e.d["was"] == "calendar" and e.d["from"] == "window":
                report.add(NOTE, e, f"{folder}: событие календаря отменено, встреча названа по окну")
            auto[folder] = e
        elif e.name == "meeting.named" and not e.d.get("error") and folder in auto and e.d["how"] != "back" and folder not in told:
            told.add(folder)
            was = auto[folder].d
            report.add(ODD, e, f"{folder}: название поправил человек. Reco выбрал: {SOURCES.get(was['from'], was['from'])}, {WHY.get(was['why'], was['why'])}")


def check_updates(events, guards, alive, report):
    """Обновление самого Reco. Страж работает отдельной программой, у него свой запуск."""
    for e in events:
        if e.name == "update.landed":
            report.add(NOTE, e, f"Reco обновлён: {e.d['was']} → {e.d['version']}")
        elif e.name == "update.returned":
            report.add(BAD, e, f"новая версия {e.d['version']} не запустилась, возвращена {e.d['was']}")
        elif e.name == "update.install_failed":
            report.add(BAD, e, f"версия {e.d['version']} не поставилась: {e.d.get('kind', 'установщик не дошёл до конца')}. Его журнал в updates/install.log")
        elif e.name == "update.save_failed":
            report.add(BAD, e, f"состояние обновления не записалось: {e.d['text']}")
    asked = [e for e in events if e.name == "update.checked"]
    good = max((e.t for e in asked if e.d["clear"]), default=None)
    bad = [e for e in asked if not e.d["clear"] and (not good or e.t > good)]
    if len(bad) > 2 and bad[-1].t - bad[0].t > timedelta(days=1):
        report.add(ODD, bad[0], f"о новых версиях не узнать {(bad[-1].t - bad[0].t).total_seconds() / 86_400:.0f} дн., попыток: {len(bad)}")
    got = max((e.t for e in events if e.name == "update.downloaded"), default=None)
    failed = [e for e in events if e.name == "update.failed" and e.d["task"] == "update_download" and e.d.get("kind") != "metered"
              and (not got or e.t > got)]
    if failed:
        report.add(ODD, failed[-1], f"новая версия не скачалась, раз: {len(failed)}, последний: {failed[-1].d['text']}")
    for name, own in guards.items():
        for e in own:
            if e.name == "guard.failed" and (e.level == "error" or e.d.get("left") == 0):
                report.add(BAD, e, f"страж обновления не справился: {e.d['text']}")
        if own[-1].name not in ("guard.stopped", "guard.returned", "guard.failed", "guard.woke") and not alive(name):
            report.add(BAD, own[-1], "страж обновления оборвался, прежняя версия могла не вернуться")


def check_parts(events, report):
    """Правки человека показывают, где Reco сам ошибся с границей встреч."""
    undone = [(e.d["why"], e.d["folder"], e.t) for e in events if e.name == "meeting.undone"]
    byhand = set()
    for e in events:
        if e.name not in ("meeting.split", "meeting.merged"):
            continue
        folder, second = e.d["folder"], e.d["second"]
        why = "split" if e.name == "meeting.split" else "merge"
        if any(w == why and f == folder and t >= e.t for w, f, t in undone):
            continue
        if why == "split":
            byhand.add((folder, second))
            report.add(NOTE, e, f"{folder}: запись разделили вручную на {e.d['at_ms'] / 60_000:.0f}-й минуте, сам Reco границу встреч не заметил")
        elif (folder, second) not in byhand:
            if e.d["stop_reason"] == "next-call":
                report.add(ODD, e, f"{folder}: объединили вручную с {second}. Reco разделил эту встречу сам и ошибся")
            else:
                report.add(NOTE, e, f"{folder}: объединили вручную с {second}, перерыв {secs(e.d['gap_ms'])}")


class Work:
    """Обработка: решения пишет программа, подробности — помощник `reco-worker` в своём запуске."""
    def __init__(self, runs, workers):
        self.steps, self.tracks, self.texts, self.asked = defaultdict(list), defaultdict(list), {}, defaultdict(list)
        self.events = sorted((e for own in [r.events for r in runs] + workers for e in own), key=lambda e: e.t)
        for e in self.events:
            if e.name in ("process.started", "process.done", "process.failed", "process.dropped", "process.empty"):
                self.steps[e.d["folder"], e.d["stage"]].append(e)
            elif e.name == "text.ready":
                self.texts[e.d["folder"]] = e
        for own in workers:
            folder = next((e.d.get("folder") for e in own if e.name == "worker.started"), None)
            for e in own:
                if e.name in ("text.listened", "text.read"):
                    self.tracks[folder].append(e)
                elif e.name == "summary.asked":
                    self.asked[folder].append(e)

    def of(self, name):
        return [e for e in self.events if e.name == name]


def check_speech(events, workers, report):
    """Живой текст во время созвона. Записи он не касается, поэтому его сбои — не «плохо», если текст вернулся."""
    for e in events:
        if e.name == "live.blocked":
            report.add(ODD, e, f"{e.d['folder']}: живого текста не было, не скачаны модели: {', '.join(e.d['models'])}")
        elif e.name == "live.failed":
            after = f"продолжен через {e.d['wait_s']} с" if e.d.get("wait_s") is not None else "до конца созвона не вернулся"
            report.add(ODD if e.d.get("wait_s") is not None else BAD, e, f"{e.d['folder']}: живой текст прервался, {after}: {e.d['text']}")
        elif e.name == "live.stopped" and e.d["lost_ms"]:
            report.add(ODD, e, f"{e.d['folder']}: живой текст не успевал, пропущено {secs(e.d['lost_ms'])} звука")
        elif e.name == "bubbles.shown" and e.d["frames"] > 50 and e.d["frame_ms"] > 5:
            report.add(ODD, e, f"облачка рисуются долго: {e.d['frame_ms']} мс на кадр, цель до 5")
    for e in (e for own in workers for e in own if e.name == "live.summary" and e.d["sound_s"] > 120):
        share = e.d["cpu_ms"] / e.d["sound_s"] / 10
        if share > 60 or e.d["peak_mb"] > 350:
            report.add(ODD, e, f"живой текст занял {share:.0f} % ядра и {e.d['peak_mb']:.0f} МБ, цель до 60 % и 350 МБ")


def check_work(work, calls, report):
    for (folder, stage), own in work.steps.items():
        failed = [e for e in own if e.name == "process.failed"]
        if failed:
            last = failed[-1]
            fixed = any(e.name == "process.done" and e.t >= last.t for e in own)
            waits = last.d["retry_in_s"] is not None
            end = "потом получилось" if fixed else "повтор назначен" if waits else "без помощи не выйдет"
            report.add(ODD if fixed or waits else BAD, last,
                       f"{folder}: {STAGES[stage]}, неудач {len(failed)}, {end}: {last.d['text']}")
    for folder, e in work.texts.items():
        length, took = e.d["length_s"], e.d["ms"] / 1000
        if length > 120 and took > length / 6:
            report.add(ODD, e, f"{folder}: {length / 60:.0f} мин звука расшифрованы за {took / 60:.0f} мин, цель — час за 10 минут")
        if e.d["peak_mb"] > 500:
            report.add(ODD, e, f"{folder}: расшифровка заняла {e.d['peak_mb']:.0f} МБ, цель до 500")
        if e.d["voices"] > 8:
            report.add(ODD, e, f"{folder}: насчитано голосов {e.d['voices']}, похоже, один человек разбит на нескольких")
        latest = {(t.name, t.d["track"]): t for t in work.tracks[folder] if t.t <= e.t}
        for track in "mic", "call":
            heard, read = latest.get(("text.listened", track)), latest.get(("text.read", track))
            if heard and heard.d["bad_frames"]:
                report.add(ODD, heard, f"{folder}: на дорожке {track} повреждённых кусков звука {heard.d['bad_frames']}")
            if heard and read and heard.d["speech_s"] > 60 and read.d["words"] < heard.d["speech_s"] * 0.3:
                report.add(ODD, read, f"{folder}: на дорожке {track} речи {heard.d['speech_s']} с, а слов только {read.d['words']}")
    for folder, asked in work.asked.items():
        if any(e.d["backup"] and not e.d["failed"] for e in asked):
            first = next((e for e in asked if e.d["failed"]), asked[0])
            report.add(ODD, first, f"{folder}: итоги готовил запасной сервис, отказал основной {first.d['via']}: "
                                   f"{(first.d['failed'] or {}).get('text', '?')}")
    for e in work.of("voices.match_failed")[-1:]:
        report.add(BAD, e, f"имя по голосу не записалось: {e.d['text']}")
    for e in work.of("voices.matched"):
        if e.d["ms"] > 3000:
            report.add(ODD, e, f"голоса сверялись {e.d['ms'] / 1000:.0f} с, всего голосов {e.d['voices']}")
    hooks = defaultdict(list)
    for e in work.of("hook.failed"):
        hooks[e.d.get("event")].append(e)
    for event, own in hooks.items():
        why = own[-1].d.get("text") or f"код {own[-1].d.get('code')}"
        report.add(BAD, own[-1], f"хук {event} не сработал, раз: {len(own)}, последний: {why}. Вывод в logs/hooks.txt")
    ready = work.of("model.ready")
    for e in work.of("process.no_models")[-1:]:
        if not any(r.t > e.t for r in ready):
            report.add(BAD, e, f"модели расшифровки не скачаны, встреч ждёт: {e.d['waiting']}")
            return
    for e in work.of("model.failed")[-1:]:
        if not any(r.t > e.t for r in ready):
            report.add(BAD, e, f"модель не скачалась: {e.d['text']}")
    # записана, прошло два часа работы программы, а за расшифровку никто не брался
    settings = work.of("process.settings")
    for call in calls:
        end = call.end
        if end and end.d["keep"] and any(s.t <= end.t and s.d["on"] for s in settings[-1:]):
            if work.events[-1].t - end.t > timedelta(hours=2) and (call.folder, "text") not in work.steps:
                report.add(BAD, end, f"{call.folder}: записана, но до расшифровки очередь не дошла")


def old_meta(path, report):
    try:
        reco = json.loads((path / "meta.json").read_text("utf-8")).get("reco") or {}
    except (OSError, ValueError):
        return
    mic = reco.get("mic") or {}
    mic = mic.get("capture") or mic
    if mic.get("jumps"):
        report.add(BAD, None, f"{path.name}: разрывов дорожки микрофона {mic['jumps']}, вставлено тишины {secs(mic['filled_ms'])}")
    for text in reco.get("warnings") or []:
        report.add(ODD, None, f"{path.name}: {text}")


def meetings(home):
    """Папка встреч: из настроек, рядом с ними или, у прототипа, та же самая."""
    try:
        own = json.loads((home / "settings.json").read_text("utf-8-sig")).get("meetings")
    except (OSError, ValueError):
        own = None
    return pathlib.Path(own) if own else next((p for p in [home / "meetings"] if p.is_dir()), home)


def check_folders(folder, since, calls, alive, report):
    known, bare = {c.folder for c in calls}, []
    for path in sorted(p for p in folder.iterdir() if p.is_dir()):
        m = re.match(r"(\d{4})\.(\d\d)\.(\d\d)-(\d\d)(\d\d)", path.name)
        if not m or datetime(*map(int, m.groups())).astimezone() < since - timedelta(minutes=1):
            continue
        if (path / ".recording.json").exists() and not alive:
            report.add(BAD, None, f"{path.name}: запись не закрыта, восстановится при следующем запуске Reco")
        elif not (path / "meta.json").exists() and not alive:
            report.add(BAD, None, f"{path.name}: нет meta.json")
        for name in "mic.opus", "call.opus":
            # у расшифрованной встречи звук удаляется по сроку
            if not (path / name).exists() and not (path / "transcript.json").exists():
                report.add(BAD, None, f"{path.name}: нет {name}")
        if path.name not in known:
            bare.append(path.name)
            old_meta(path, report)
    if bare:
        report.add(NOTE, None, f"записи без журнала, известно только то, что в meta.json: {', '.join(bare)}")


def analyze(folder, since, tests=False):
    folder, now, report = pathlib.Path(folder), datetime.now().astimezone(), Report()
    events, broken = load(folder, since)
    by_run = defaultdict(list)
    for e in events:
        by_run[e.run].append(e)
    helper = {name for name, own in by_run.items() if any(e.name.startswith(("worker.", "text.", "summary.")) for e in own)}
    workers = [by_run[name] for name in helper]
    windows = {name: own for name, own in by_run.items() if any(e.name.startswith("window.") for e in own)
               and not any(e.name.startswith("app.") for e in own)}
    guards = {name: own for name, own in by_run.items() if any(e.name == "guard.started" for e in own)}
    runs = [Run(own, not any(e.name == "app.stopped" for e in own) and running(name)) for name, own in by_run.items()
            if name and name not in helper and name not in windows and name not in guards]
    runs = [r for r in runs if tests or not r.about.get("test")]
    for run in runs:
        check_run(run, now, report)
        for call in run.calls:
            check_call(call, run, report)
    check_windows(windows, running, report)
    check_calendar(runs, report)
    calls = [c for r in runs for c in r.calls]
    check_between(calls, report)
    own = sorted((e for run in runs for e in run.events), key=lambda e: e.t)
    check_parts(own, report)
    check_updates(own, guards, running, report)
    check_names(own, report)
    check_speech(own, workers, report)
    work = Work(runs, workers)
    check_work(work, calls, report)
    if folder.exists():
        check_folders(meetings(folder), since, calls, any(r.alive for r in runs), report)
    # оборванный процесс может не дописать последнюю строку
    cut = [own for own in workers if own[-1].name not in ("worker.stopped", "worker.failed")]
    if len(broken) > sum(bool(r.start and not r.stop) for r in runs) + len(cut):
        report.add(ODD, None, f"нечитаемые строки журнала: {', '.join(broken[:5])}")
    rank = {BAD: 0, ODD: 1, NOTE: 2}
    report.found.sort(key=lambda f: (rank[f[0]], f[1] or now))
    return runs, calls, report.found, work


def others(runs):
    """Сколько держали микрофон программы, которых нет в списке записи."""
    total = Counter()
    for run in runs:
        marks = [e for e in run.events if e.name == "mic.users"]
        for a, b in zip(marks, marks[1:] + [run.events[-1]]):
            for exe in {u["app"] for u in a.d["list"] if not u["wanted"]}:
                total[exe] += (b.t - a.t).total_seconds()
    return total


def variant(ev, v):
    """Строка о заголовке окна или событии календаря."""
    if ev == "call.topic":
        about = f"окно {v['window']}, виден {v['shown_s']} с, с {v['from_s']} по {v['to_s']} с"
    else:
        marks = [f"начало {v['shift_min']:+} мин", f"людей {v['people']}"] + ["ссылка"] * v["link"]
        marks += [f"{name} {v[key]}" for key, name in (("score", "оценка"), ("alike", "сходство")) if v[key] is not None]
        about = ", ".join(marks)
    return f"      {VARIANT.get(v['why'], v['why'])}: «{v['text'] or 'из невыбранного календаря'}» ({about})"


def names(folder, id):
    """Как выбирали название встречи, вместе со словами: они лежат только в её папке."""
    try:
        notes = json.loads((meetings(pathlib.Path(folder)) / id / ".reco.json").read_text("utf-8")).get("name_log") or []
    except (OSError, ValueError):
        return []
    out = []
    for n in notes:
        window = n["ev"] == "call.topic"
        when = {"live": "по ходу записи", "seam": "на стыке встреч", "end": "в конце"}[n["when"]] if window else "по ходу записи" if n["live"] else "после записи"
        rows = [variant(n["ev"], v) for v in n["variants" if window else "events"] if window or v["why"] != "time"]
        out.append(f"    {n['t'][11:19]} {'окна' if window else 'календарь'}, {when}: {WHY.get(n['why'], n['why'])}")
        out += rows + [f"      ещё {n['more']}"] * bool(n["more"])
    return out


def show(folder, since, tests, names_of=None):
    runs, calls, found, work = analyze(folder, since, tests)
    print(f"Reco с {since:%Y-%m-%d %H:%M}, папка {folder}")
    if not runs:
        print("Журнала за это время нет.")
    for r in runs:
        state = "установка" if not r.start else "работает" if r.alive else "остановлен" if r.stop else "ОБОРВАН"
        print(f"  запуск {r.events[0].t:%m-%d %H:%M} – {r.events[-1].t:%m-%d %H:%M}, {state}, сборка {r.about.get('build', '?')}, "
              f"созвонов {len(r.calls)}, событий {len(r.events)}")
    if calls:
        print("\nСозвоны")
    for c in sorted(calls, key=lambda c: c.start.t):
        if not c.end:
            print(f"  {c.start.t:%m-%d %H:%M} {c.app}: не закрыт")
            continue
        details = c.end.d.get("details") or {}
        heard = details.get("heard_seconds") or {}
        print(f"  {c.start.t:%m-%d %H:%M} {c.app}: {c.end.d['duration_ms'] / 60_000:.1f} мин, {c.end.d['reason']}, "
              f"голоса из {(details.get('call') or {}).get('source', '?')}, звук: микрофон {heard.get('mic', '?')} с, "
              f"звонок {heard.get('call', '?')} с, программа {heard.get('app', '?')} с" + ("" if c.end.d["keep"] else ", удалён"))
    chosen = {e.d["folder"]: e for r in runs for e in r.events if e.name == "name.chosen"}
    if chosen:
        print("\nНазвания" + ("" if names_of else ". Все варианты со словами: --names или --names ПАПКА_ВСТРЕЧИ"))
    for id, e in sorted(chosen.items()):
        if names_of in (None, "", id):
            print(f"  {id}: {SOURCES.get(e.d['from'], e.d['from'])}, {WHY.get(e.d['why'], e.d['why'])}")
            print("".join(line + "\n" for line in names(folder, id)) if names_of is not None else "", end="")
    if work.texts:
        print("\nОбработка")
    for name, e in sorted(work.texts.items()):
        d, done = e.d, [s for s in work.steps.get((name, "summary"), []) if s.name == "process.done"]
        summary = f"итоги {done[-1].d['result'].get('via')} за {done[-1].d['ms'] / 1000:.0f} с" if done else "без итогов"
        print(f"  {name}: звука {d['length_s'] / 60:.1f} мин, расшифрован за {d['ms'] / 1000:.0f} с, слов {d['mic_words']} своих и "
              f"{d['call_words']} чужих, эха убрано {d['echo_words']}, голосов {d['voices']}, {summary}")
    holders = [(exe, s) for exe, s in others(runs).most_common(8) if s >= 60]
    if holders:
        print("\nМикрофон держали программы не из списка записи")
        print("  " + ", ".join(f"{exe} {s / 60:.0f} мин" for exe, s in holders))
    counts = Counter(f[0] for f in found)
    print(f"\nНайдено: сбоев {counts[BAD]}, странностей {counts[ODD]}, к сведению {counts[NOTE]}")
    for kind, t, text, where in found:
        print(f"  {kind} {f'{t:%m-%d %H:%M:%S} ' if t else ''}{text}{f'  [{where}]' if where else ''}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    p = argparse.ArgumentParser(description="Разбор работы Reco за последние дни")
    p.add_argument("--days", type=float, default=3)
    p.add_argument("--dir", type=pathlib.Path, help="по умолчанию Reco и Reco Probe в папке пользователя")
    p.add_argument("--tests", action="store_true", help="показывать и проверочные запуски")
    p.add_argument("--names", nargs="?", const="", metavar="ПАПКА_ВСТРЕЧИ", help="из чего выбирали названия, вместе со словами")
    a = p.parse_args()
    homes = [a.dir] if a.dir else [p for p in (pathlib.Path.home() / n for n in ("Reco", "Reco Probe")) if p.is_dir()]
    for n, home in enumerate(homes):
        if n:
            print()
        show(home, datetime.now().astimezone() - timedelta(days=a.days), a.tests, a.names)


if __name__ == "__main__":
    main()
