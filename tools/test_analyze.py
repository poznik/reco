"""Правила разбора на выдуманном журнале: python tools/test_analyze.py, меньше секунды."""
import json
import pathlib
import sys
import tempfile
import unittest
from datetime import datetime, timedelta

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import analyze  # noqa: E402

ZERO = datetime.now().astimezone().replace(microsecond=0) - timedelta(hours=1)
APP = "call.exe"
USERS = {"list": [{"app": APP, "root": 7, "wanted": True}, {"app": "mic-tool.exe", "root": 8, "wanted": False}]}


def ended(folder="a", **more):
    details = {"warnings": [], "heard_seconds": {"mic": 9, "call": 50, "app": 50}, "call": {"source": "app"}}
    return {"folder": folder, "reason": "call-ended", "keep": True, "duration_ms": 60_000, "tail_ms": 20_000, "details": details, **more}


def level(call_db, app_db=-20.0, cpu=0):
    return {"app": APP, "app_db": app_db, "call_db": call_db, "cpu_ms": cpu, "in_ram_mb": 3, "private_mb": 5}


class Rules(unittest.TestCase):
    def found(self, *events, start=True, stop=True):
        """events: (секунда, имя, данные[, запуск[, важность]]). Возвращает строки «ВИД текст»."""
        events = list(events)
        if start:
            events.insert(0, (0, "app.started", {"build": "x", "tail_ms": 20_000, "test": False}))
        if stop:
            events.append((max(e[0] for e in events) + 1, "app.stopped", {}))
        with tempfile.TemporaryDirectory() as tmp:
            folder = pathlib.Path(tmp)
            (folder / "logs").mkdir()
            for s, name, data, *more in sorted(events, key=lambda e: e[0]):
                run, level = (*more, *("r-999999", "info")[len(more):])
                t = ZERO + timedelta(seconds=s)
                with open(folder / "logs" / f"reco-{t:%Y-%m-%d}.jsonl", "a", encoding="utf-8") as f:
                    f.write(json.dumps({"t": t.isoformat(), "run": run, "lvl": level, "ev": name, "d": data}) + "\n")
            return [f"{k} {text}" for k, _, text, _ in analyze.analyze(folder, ZERO - timedelta(hours=1))[2]]

    def one(self, found, part):
        self.assertEqual(len(found), 1, found)
        self.assertIn(part, found[0])

    def call(self, *inside, end=None, at=10):
        started = (at, "call.started", {"app": APP, "root": 7, "folder": "a"})
        return [(at, "mic.users", USERS), started, *inside, (at + 80, "call.ended", end or ended())]

    def test_исправная_работа_без_замечаний(self):
        self.assertEqual(self.found(*self.call((20, "call.levels", level(-21.0)), (30, "call.levels", level(-22.0, cpu=100)))), [])

    def test_название_поправил_человек(self):
        chosen = lambda s, was, now, why: (s, "name.chosen", {"folder": "a", "was": was, "from": now, "why": why, "chars": 9})
        named = lambda s, how, **more: (s, "meeting.named", {"folder": "a", "how": how, "was": "window", "from": "own", "error": None, **more})
        self.assertEqual(self.found(chosen(1, "none", "calendar", "time")), [])
        self.assertEqual(self.found(named(1, "own")), [], "Reco названия не давал")
        found = self.found(chosen(1, "none", "calendar", "time"), chosen(2, "calendar", "window", "window"), named(3, "second"), named(4, "own"))
        self.assertEqual(len(found), 2, found)
        self.assertIn("СТРАННО a: название поправил человек. Reco выбрал: тема окна", found[0])
        self.assertIn("событие календаря отменено", found[1])
        self.assertEqual(self.found(chosen(1, "none", "calendar", "time"), named(2, "back"), named(3, "own", error="нет")), [])

    def test_варианты_названия_со_словами(self):
        window = {"ev": "call.topic", "t": "2026-12-25T16:00:14.000+04:00", "when": "end", "why": "none", "more": 1,
                  "variants": [{"window": 2, "shown_s": 1, "from_s": 5, "to_s": 6, "why": "service", "text": "Меню окна"}]}
        event = {"shift_min": 0, "people": 3, "link": True, "score": 1.8, "alike": None}
        day = {"ev": "calendar.matched", "t": "2026-12-25T16:00:15.000+04:00", "live": False, "why": "time", "more": 0,
               "events": [{**event, "why": "chosen", "text": "Планёрка"}, {**event, "why": "time", "text": "Вечером"}, {**event, "why": "calendar", "text": None}]}
        with tempfile.TemporaryDirectory() as tmp:
            place = pathlib.Path(tmp) / "meetings" / "a"
            place.mkdir(parents=True)
            self.assertEqual(analyze.names(tmp, "a"), [])
            (place / ".reco.json").write_text(json.dumps({"name_log": [window, day]}), "utf-8")
            text = "\n".join(analyze.names(tmp, "a"))
        for part in "всплывающее окно: «Меню окна»", "ещё 1", "ВЫБРАН: «Планёрка» (начало +0 мин, людей 3, ссылка, оценка 1.8)", "невыбранного календаря":
            self.assertIn(part, text)
        self.assertNotIn("Вечером", text)

    def test_созвон_не_записан(self):
        self.one(self.found((10, "mic.users", USERS)), "созвон не записан")

    def test_событие_о_микрофоне_не_пришло(self):
        self.one(self.found((9, "mic.missed", {"came": [APP], "gone": [], "blind": False}), *self.call()), "узнали только при сверке")
        self.one(self.found((9, "mic.missed", {"came": [], "gone": [], "blind": True})), "ослепли")
        gone = [(s, "mic.missed", {"came": [], "gone": [APP], "blind": False}) for s in (9, 19)]
        self.one(self.found(*gone), "К СВЕДЕНИЮ Windows промолчала об отпущенном микрофоне, раз: 2")

    def test_созвон_просили_не_записывать(self):
        skipped = (10, "call.skipped", {"app": APP, "root": 7, "why": "quiet"})
        self.assertEqual(self.found((10, "mic.users", USERS), skipped, (90, "mic.users", USERS)), [])
        ended_skip = (100, "call.skip_ended", {"app": APP, "why": "call-ended"})
        self.one(self.found((10, "mic.users", USERS), skipped, ended_skip, (200, "mic.users", USERS)), "созвон не записан")

    def test_пауза_не_провал(self):
        paused = [(s, "call.levels", {**level(None), "paused": True}) for s in (20, 30, 40)]
        self.assertEqual(self.found(*self.call(*paused)), [])

    def test_установка_не_обрыв(self):
        self.assertEqual(self.found((10, "app.installed", {}), start=False, stop=False), [])

    def test_упал(self):
        self.one(self.found((10, "app.alive", {"calls": 0, "cpu_ms": 1, "in_ram_mb": 2, "private_mb": 2}), stop=False), "без нормальной остановки")

    def test_одна_встреча_порвана_на_две(self):
        second = [(120, "call.started", {"app": APP, "root": 7, "folder": "b"}), (200, "call.ended", ended("b"))]
        self.one(self.found(*self.call(), *second), "из двух частей")

    def test_следующая_встреча_сразу(self):
        def seam(**more):
            d = {"app": APP, "next": True, "by": "title", "end_ms": 70_000, "start_ms": 72_500, "late_ms": 9_000, "keep": True, **more}
            second = [(90, "call.started", {"app": APP, "root": 7, "folder": "b"}), (200, "call.ended", ended("b"))]
            return self.found(*self.call((89, "call.seam", d), end=ended(reason="next-call", tail_ms=0)), *second)
        self.one(seam(), "К СВЕДЕНИЮ call.exe: следующая встреча началась через 2.5 с после a, записи разделены по окну")
        self.assertIn("СТРАННО call.exe, a: следующую встречу узнали только через 90.0 с", " ".join(seam(late_ms=90_000)))
        same = {"app": APP, "next": False, "by": "title"}
        self.assertEqual(self.found(*self.call((40, "call.seam", same))), [])
        self.one(self.found(*self.call((40, "call.seam", {**same, "by": "nothing"}))), "не понять, та же ли это встреча, раз: 1")
        self.one(self.found(*self.call((40, "call.slipped", {"app": APP}))), "Возможно, в записи две встречи")
        self.one(self.found(*self.call((40, "call.split_failed", {"app": APP, "text": "диск"}))), "СБОЙ две встречи подряд остались одной записью")

    def test_папка_удалённой_записи_досталась_следующей(self):
        again = [(95, "call.started", {"app": APP, "root": 7, "folder": "a"}), (200, "call.ended", ended())]
        self.one(self.found(*self.call(end=ended(reason="discarded", keep=False)), *again), "не сохранена по просьбе")

    def test_потеря_звука_и_тишина_устройства(self):
        gap = {"track": "output", "at_ms": 1, "filled_ms": 5_000, "dropped_ms": 0}
        self.one(self.found(*self.call((40, "capture.gap", gap))), "потеряно 5.0 с")
        quiet = (34, "capture.packets", {"track": "output", "coming": False, "at_ms": 1})
        back = (40, "capture.packets", {"track": "output", "coming": True, "at_ms": 1})
        self.assertEqual(self.found(*self.call(quiet, (40, "capture.gap", gap), back)), [])

    def test_дыры_закрыты_звуком_устройства(self):
        gap = (40, "capture.gap", {"track": "app", "at_ms": 1, "filled_ms": 5_000, "dropped_ms": 0})
        self.one(self.found(*self.call(gap)), "потеряно 5.0 с дорожки app")
        end = ended()
        end["details"]["call"]["patched_ms"] = 4_200
        self.one(self.found(*self.call(gap, end=end)), "К СВЕДЕНИЮ")

    def test_дорожка_пуста_а_программа_звучит(self):
        self.one(self.found(*self.call(*[(s, "call.levels", level(None)) for s in (20, 30, 40)])), "30 с программа звучала")
        self.assertEqual(self.found(*self.call((20, "call.levels", level(None)), (30, "call.levels", level(-20.0)))), [])

    def test_ждали_диск_и_много_процессора(self):
        slow = (25, "recorder.slow", {"what": "disk", "ms": 5_200})
        found = self.found(*self.call((20, "call.levels", level(-20.0)), slow, (40, "call.levels", level(-20.0, cpu=2_000))))
        self.assertTrue(any("ждала диск" in f for f in found) and any("10.0 % ядра" in f for f in found), found)

    def test_смена_наушников_замечена_поздно(self):
        def moved(noticed):
            return self.found(*self.call((40, "call.output", {"app": APP, "to": "наушники", "noticed": noticed})))
        self.assertEqual(moved("event"), [])
        self.one(moved("clock"), "могли пропасть")

    def test_запись_прыгает_между_устройствами(self):
        def moved(*seconds):
            return self.found(*self.call(*((s, "call.output", {"app": APP, "to": str(s), "noticed": "event"}) for s in seconds)))
        self.assertEqual(moved(20, 40), [])
        self.one(moved(20, 20.2, 31, 31.3), "прыгала между устройствами вывода, раз: 2")

    def test_поздний_конец(self):
        self.one(self.found(*self.call(end=ended(tail_ms=40_000))), "закрыта через 40.0 с")

    def step(self, at, name, stage="text", **more):
        return at, f"process.{name}", {"folder": "a", "stage": stage, "ms": 9_000, "via": None, **more}

    def helper(self, at, speech=600, words=900, **more):
        """Помощник расшифровал встречу «a»."""
        d = {"folder": "a", "length_s": 1200, "ms": 60_000, "peak_mb": 320, "voices": 2, "mic_words": 9, "call_words": words,
             "echo_words": 0, **more}
        return [(at, "worker.started", {"task": "transcribe", "folder": "a"}, "w-1"),
                (at, "text.listened", {"track": "call", "speech_s": speech, "bad_frames": 0}, "w-1"),
                (at, "text.read", {"track": "call", "words": words}, "w-1"), (at, "text.ready", d, "w-1"),
                (at, "worker.stopped", {"task": "transcribe", "folder": "a"}, "w-1")]

    def test_обработка_без_замечаний(self):
        self.assertEqual(self.found(self.step(1, "started"), *self.helper(2), self.step(3, "done", result={})), [])

    def test_обработка_не_вышла(self):
        first, last = (self.step(s, "failed", kind="net", text="нет сети", retry_in_s=wait) for s, wait in ((2, 60), (4, None)))
        self.one(self.found(first), "СТРАННО a: расшифровка, неудач 1, повтор назначен: нет сети")
        self.one(self.found(first, last), "СБОЙ a: расшифровка, неудач 2, без помощи не выйдет")
        self.one(self.found(first, last, self.step(6, "done", result={})), "СТРАННО a: расшифровка, неудач 2, потом получилось")

    def test_расшифровка_подозрительна(self):
        self.one(self.found(*self.helper(2, words=100)), "речи 600 с, а слов только 100")
        self.one(self.found(*self.helper(2, ms=400_000)), "цель — час за 10 минут")
        self.one(self.found(*self.helper(2, peak_mb=900)), "заняла 900 МБ")
        self.one(self.found(*self.helper(2, voices=12)), "голосов 12")

    def test_узнавание_голосов(self):
        def matched(ms):
            return 2, "voices.matched", {"why": "queue", "known": 3, "voices": 40, "changed": ["a"], "skipped": 0, "judged": [], "ms": ms}
        self.assertEqual(self.found(self.step(1, "started", "voices"), matched(20), self.step(3, "done", "voices", result={})), [])
        self.one(self.found(matched(4_000)), "голоса сверялись 4 с, всего голосов 40")
        self.one(self.found((2, "voices.match_failed", {"folder": "a", "text": "нет места"}, "r-999999", "error")), "СБОЙ имя по голосу не записалось: нет места")
        self.one(self.found(self.step(2, "failed", "voices", kind="job", text="память", retry_in_s=60)), "a: узнавание голосов, неудач 1")

    def test_запасной_сервис_и_хук(self):
        asked = [(2, "summary.asked", {"via": via, "backup": backup, "failed": failed}, "w-2")
                 for via, backup, failed in (("codex", False, {"text": "лимит"}), ("ollama", True, None))]
        self.one(self.found((1, "worker.started", {"task": "summary", "folder": "a"}, "w-2"), *asked), "отказал основной codex: лимит")
        hook = {"event": "summary.ready", "folder": "a", "code": 1}
        self.one(self.found((1, "hook.failed", hook), (2, "hook.failed", hook)), "хук summary.ready не сработал, раз: 2, последний: код 1")

    def test_расшифровка_не_началась(self):
        on, late = (0, "process.settings", {"on": True}), 10_000
        alive = [(s, "app.alive", {"cpu_ms": 0, "calls": 0, "in_ram_mb": 2}) for s in range(600, late, 600)]
        self.one(self.found(on, *self.call(), *alive), "очередь не дошла")
        self.assertEqual(self.found(on, *self.call(), self.step(95, "started"), self.step(96, "done", result={}), *alive), [])
        self.one(self.found((1, "process.no_models", {"waiting": 2, "mb": 365})), "модели расшифровки не скачаны, встреч ждёт: 2")
        self.assertEqual(self.found((1, "process.no_models", {"waiting": 2}), (2, "model.ready", {"id": "x"}, "w-3")), [])

    def test_окно(self):
        opened = (1, "window.opened", {"what": "main", "ms": 300}, "u-999999")
        closed = (9_000, "window.closed", {"s": 8_999, "cpu_ms": 900, "peak_mb": 150}, "u-999999")
        failed = (5, "window.failed", {"what": "список", "kind": "COMException", "text": "нет места", "at": "Records.cs:1"}, "u-999999", "error")
        self.assertEqual(self.found(opened, closed, start=False, stop=False), [], "долгая тишина в журнале окна — не странность")
        self.one(self.found(opened), "окно закрылось само")
        self.one(self.found(opened, failed, closed, start=False, stop=False), "СБОЙ ошибка в окне: список COMException Records.cs:1: нет места")

    def test_обновление(self):
        about = {"version": "0.2.0", "was": "0.1.0", "running": "0.2.0"}
        guard = [(1, "guard.started", about, "g-999999"), (9, "guard.stopped", {"why": "Lives"}, "g-999999")]
        self.one(self.found((5, "update.landed", about), *guard), "К СВЕДЕНИЮ Reco обновлён: 0.1.0 → 0.2.0")
        self.one(self.found((5, "update.returned", about)), "СБОЙ новая версия 0.2.0 не запустилась, возвращена 0.1.0")
        self.one(self.found((5, "update.install_failed", {"version": "0.2.0", "kind": "blocked"})), "версия 0.2.0 не поставилась: blocked")
        self.one(self.found(guard[0]), "СБОЙ страж обновления оборвался")
        broken = {"what": "guard", "text": "диск"}
        self.one(self.found(guard[0], (9, "guard.failed", broken, "g-999999", "error")), "не справился: диск")
        failed = (5, "update.failed", {"task": "update_download", "kind": "offline", "text": "нет сети"})
        self.one(self.found(failed), "СТРАННО новая версия не скачалась, раз: 1, последний: нет сети")
        self.assertEqual(self.found(failed, (6, "update.downloaded", {"version": "0.2.0"})), [])
        self.assertEqual(self.found((5, "update.checked", {"clear": False})), [], "одна неудача — не беда")

    def test_утечка_в_ожидании(self):
        def marks(grow):
            return [(s, "app.alive", {"cpu_ms": 0, "calls": 0, "in_ram_mb": 2 + n * grow, "private_mb": 3 + n * grow})
                    for n, s in enumerate(range(1, 12_000, 600))]
        self.one(self.found(*marks(.4)), "СБОЙ утечка: в ожидании память выросла на 7.6 МБ за 3.2 ч")
        self.assertEqual(self.found(*marks(.05)), [])
        self.assertIn("отметок: 6", " ".join(self.found(*marks(1))))

    def test_тишина_в_журнале(self):
        mark = {"cpu_ms": 0, "calls": 0, "in_ram_mb": 2, "private_mb": 3}
        later = (20_000, "device.defaults", {"mic": "a", "output": "b"})
        self.one(self.found((1, "app.alive", mark), later), "СТРАННО в журнале тишина 333 минут")
        # версия 0.1.9 отметок в обычный журнал не писала: о тишине и об утечках судить не по чему
        self.one(self.found((1, "device.defaults", {"mic": "a", "output": "c"}), later), "К СВЕДЕНИЮ отметок «жив» в журнале нет")

    def test_связь_с_окном(self):
        lost = {"text": "канал закрыт"}
        self.assertEqual(self.found((1, "window.failed", lost, "r-999999", "warn")), [])
        self.one(self.found(*[(s, "window.failed", lost, "r-999999", "warn") for s in range(1, 9)]), "не смогло соединиться с Reco, раз: 8")
        self.one(self.found((1, "window.failed", lost, "r-999999", "error")), "сбой связи с окном: канал закрыт")

    def test_календарь_молчит(self):
        asked = [(s, "calendar.asked", {"events": None, "error": "WinCal не запущен"}) for s in (0, 600, 1_200, 12_000)]
        alive = [(s, "app.alive", {"cpu_ms": 0, "calls": 0, "in_ram_mb": 2}) for s in range(600, 12_000, 600)]
        self.one(self.found(*asked, *alive), "календарь не отвечает 3 ч: WinCal не запущен")
        self.assertEqual(self.found(*asked, *alive, (12_001, "calendar.asked", {"events": 3, "error": None})), [])

    def test_встречи_поправил_человек(self):
        split = {"folder": "a", "second": "b", "at_ms": 600_000}
        merged = {"folder": "a", "second": "b", "gap_ms": 90_000, "stop_reason": "call-ended"}
        self.one(self.found((1, "meeting.split", split)), "К СВЕДЕНИЮ a: запись разделили вручную")
        self.assertEqual(self.found((1, "meeting.split", split), (5, "meeting.undone", {"why": "split", "folder": "a"})), [], "правку вернули")
        self.one(self.found((1, "meeting.merged", merged)), "К СВЕДЕНИЮ a: объединили вручную с b")
        auto = {**merged, "stop_reason": "next-call"}
        self.one(self.found((1, "meeting.merged", auto)), "СТРАННО a: объединили вручную с b. Reco разделил эту встречу сам и ошибся")
        self.one(self.found((1, "meeting.split", split), (5, "meeting.merged", auto)), "разделили вручную")
        self.one(self.found((1, "meeting.swap_failed", {"why": "split", "folder": "a", "text": "диск полон"}, "r-999999", "error")), "СБОЙ встреча не разделилась")

    def test_живой_текст(self):
        stop = {"folder": "a", "why": "call-ended", "seconds": 60, "words": 9, "phrases": 2, "restarts": 0, "lost_ms": 0}
        fail = lambda wait: (2, "live.failed", {"folder": "a", "text": "оборвался", "wait_s": wait})
        self.assertEqual(self.found((1, "live.started", {"folder": "a"}), (9, "live.stopped", stop)), [])
        self.one(self.found(fail(2), (9, "live.stopped", stop)), "СТРАННО a: живой текст прервался, продолжен через 2 с")
        self.one(self.found(fail(None), (9, "live.stopped", stop)), "СБОЙ a: живой текст прервался, до конца созвона не вернулся")
        self.one(self.found((9, "live.stopped", {**stop, "lost_ms": 4000})), "пропущено 4.0 с")
        self.one(self.found((1, "live.blocked", {"folder": "a", "why": "no-models", "models": ["gigaam-v4"]})), "не скачаны модели: gigaam-v4")


if __name__ == "__main__":
    unittest.main()
