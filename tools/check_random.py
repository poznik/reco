"""Случайные созвоны на живом звуке: сочетания подобраны так, чтобы каждая пара значений таблицы встретилась.

    python tools/build.py build --release && python tools/check_random.py [НОМЕР…]

Около сорока созвонов по 45 секунд, по двенадцать сразу. «Связь» идёт отдельно: ради неё Windows приглушает остальных. Каждый щёлкает своим тоном, поэтому видно, чей звук
куда попал: потерянный щелчок, звук на паузе и чужой голос в записи — нарушения. Прогон случаен, его номер
напечатан сверху: `RECO_SEED=номер` повторяет те же сочетания в те же мгновения, номера в командной строке
оставляют только эти созвоны. Остальные переменные — в check_capture.py. Звук настоящего микрофона не пишется.
"""
import ctypes
import itertools
import json
import os
import random
import shutil
import subprocess
import sys
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime

import numpy as np

import check_processing as processing
import rules
from check_capture import JOBS, RATE, WORK, app, call, free_output, main_output, pcm, queue, yield_to_call
from check_tray import Reco, ask

TABLE = {
    "звук": ("обычный", "связь", "дочерний процесс", "вывод не виден"),
    "микрофон": ("держит", "отпускает на время"),
    "вывод": ("основной", "другой", "переезд", "сигнал на втором", "слушает чужой"),
    "начало": ("обычное", "до запуска Reco", "через секунду после прошлой", "под «Не записывать»"),
    "конец": ("вышел", "процесс убит", "звук тянется", "тишина при микрофоне"),
    "действие": ("нет", "пауза", "стоп", "не сохранять", "записать сейчас", "имя"),
    "когда": ("в начале", "в середине", "на отсчёте", "на стыке"),
    "помеха": ("нет", "занят процессор", "медленный диск", "идёт расшифровка"),
}
TAIL = 8  # секунд до закрытия записи
REST = (5, 8)  # когда программа ненадолго отпускает микрофон
SEAM = 10, 12  # микрофон отпущен между двумя встречами
FOLD = "2026.12.20"  # чужая встреча, которую Reco расшифровывает
LOUD = 25  # щелчок играет с размахом 160
STEP = 75  # Гц между голосами соседей


def possible(c):
    """Чего не бывает или что здесь не проверить."""
    # «связь» на втором устройстве переводит наушники Bluetooth в режим разговора и рвёт звук всем соседям
    if c["звук"] == "связь" and c["вывод"] in ("переезд", "сигнал на втором"):
        return False
    if c["звук"] == "вывод не виден" and (c["вывод"] != "основной" or c["конец"] in ("звук тянется", "тишина при микрофоне")):
        return False
    return not (c["конец"] == "процесс убит" and c["когда"] == "на отсчёте")


def pairs(c):
    return set(itertools.combinations(c.items(), 2))


def cover(rng):
    """Сочетания, в которых есть каждая возможная пара значений."""
    def any_with(fixed=()):
        for _ in range(500):
            c = {k: rng.choice(v) for k, v in TABLE.items()} | dict(fixed)
            if possible(c):
                return c
    left = {p for p in itertools.chain(*(itertools.product([(a, x) for x in TABLE[a]], [(b, y) for y in TABLE[b]])
                                         for a, b in itertools.combinations(TABLE, 2))) if any_with(p)}
    found = []
    while left:
        start = rng.choice(sorted(left))
        found.append(max((any_with(start) for _ in range(150)), key=lambda c: len(pairs(c) & left)))
        left -= pairs(found[-1])
    return found


class Story:
    """Один созвон: что сделали, когда и что должно остаться."""

    def __init__(self, n, combo, rng):
        self.n, self.c, self.name = n, combo, f"r{n:02}"
        self.tone = 760 + STEP * (n * 7 % 36)
        self.seam = combo["когда"] == "на стыке"
        self.end = 30 if self.seam else 26
        self.shift = rng.uniform(-0.6, 0.6)
        self.did, self.problems, self.notes = {}, [], []

    def __str__(self):
        return f"№ {self.n}: " + ", ".join(v for v in self.c.values() if v not in ("нет", "обычный", "держит", "основной", "обычное"))

    def options(self):
        c, end = self.c, self.end
        main, free = main_output(), free_output()
        o = ["--tone", self.tone, "--played", WORK / f"{self.name}.pcm", "--window", 1, 0, 99, "Программа"]
        o += {"связь": ["--category", 3], "дочерний процесс": ["--child"], "вывод не виден": ["--no-output"]}.get(c["звук"], [])
        where = "другой" if c["звук"] == "связь" and c["вывод"] == "основной" else c["вывод"]
        o += {"другой": ["--output", free], "переезд": ["--move-at", 8, "--move-to", free],
              "сигнал на втором": ["--beep-to", free, "--beep-at", 5],
              "слушает чужой": ["--output", free, "--listens", main, "--listens-at", 3]}.get(where, [])
        if self.seam:
            o += ["--window", 2, 0, SEAM[0], "Встреча · А", "--window", 3, SEAM[1], end, "Встреча · Б"]
        else:
            o += ["--window", 2, 0, end, "Встреча · А"]
        offs = [REST] * (c["микрофон"] == "отпускает на время") + [SEAM] * self.seam
        offs += [(end - 8, 99)] * (c["конец"] == "звук тянется")
        for off in offs:
            o += ["--mic-off", *off]
        if c["конец"] == "тишина при микрофоне":
            o += ["--sound-until", end - 12]
        return o + ["--leave", end]

    def until(self, second):
        time.sleep(max(0, self.zero + second - time.time()))

    def step(self, name, do):
        """Делает и запоминает, с какого мига и по какой: секунды от начала созвона."""
        began = time.time()
        answer = do()
        self.did[name] = began - self.zero, time.time() - self.zero
        return answer

    def live(self):
        return ask(self.reco, "state")["calls"]

    def act(self):
        reco, what, when = self.reco, self.c["действие"], self.c["когда"]
        if what == "нет":
            return
        self.until({"в начале": 4, "в середине": 14, "на отсчёте": self.end + 4, "на стыке": SEAM[1] + 1.5}[when] + self.shift)
        if what == "записать сейчас" and self.c["начало"] == "под «Не записывать»":
            return self.step("record", lambda: reco.send("Включить запись сейчас"))
        now = self.live()
        if len(now) != 1:
            self.problems.append(f"к мигу «{what}» записей {len(now)}")
            return
        if what == "пауза":
            self.step("pause", lambda: reco.send("Пауза"))
            time.sleep(3)
            self.step("resume", lambda: reco.send("Продолжить"))
        elif what == "не сохранять":
            self.step("discard", lambda: ask(reco, "discard", id=now[0]["id"]))
        elif what == "имя":
            self.step("title", lambda: ask(reco, "choose", id=now[0]["folder"], title=self.title))
        else:
            self.step("stop", lambda: reco.send("Остановить запись"))
            if what == "записать сейчас":
                time.sleep(3)
                # на занятом процессоре «Стоп» исполняется секунды, а до того в меню ещё прошлая запись
                hurry = time.time() + 5
                while self.live() and time.time() < hurry:
                    time.sleep(0.1)
                self.step("record", lambda: reco.send("Записать сейчас"))

    @property
    def title(self):
        return f"Своё имя {self.n}"

    def play(self):
        c, exe, extra, more = self.c, app(self.name), [], {}
        if c["помеха"] == "медленный диск":
            extra = ["--stall", 5000]
        if c["помеха"] == "идёт расшифровка":
            more = {"process": True}
        self.reco = reco = Reco(self.name, [exe], *extra, start=False, tail_seconds=TAIL, widget=False, **more)
        if more:
            processing.models(reco.home)
            processing.meeting(reco.home, FOLD + "-1300", times=5)
        self.log = WORK / f"fake-{self.name}.log"
        burn = None
        early = c["начало"] == "до запуска Reco"
        if not early:
            reco.start()
            time.sleep(4 if more else 1)
        if c["начало"] == "через секунду после прошлой":
            call(exe, 8, "--tone", self.tone).wait()
            time.sleep(1)
        if c["начало"] == "под «Не записывать»":
            reco.send("30 минут")
        self.zero = time.time()
        life = self.end + TAIL + 5
        fake = call(exe, life, *self.options())
        if early:
            time.sleep(3)
            self.step("launch", reco.start)
        if c["помеха"] == "занят процессор":
            burn = subprocess.Popen([sys.executable, "-c", f"import time\nt=time.time()+{life}\nwhile time.time()<t: pass"])
            for process in reco.process, burn:
                handle = ctypes.c_void_p(int(process._handle))
                assert ctypes.windll.kernel32.SetProcessAffinityMask(handle, ctypes.c_size_t(1 << self.n % os.cpu_count()))
        if c["начало"] == "под «Не записывать»" and c["действие"] != "записать сейчас":
            self.until(2)
            self.step("allow", lambda: reco.send("Включить запись сейчас"))
        actor = threading.Thread(target=self.guarded, args=(self.act,))
        actor.start()
        if c["конец"] == "процесс убит":
            self.until(self.end + self.shift)
            self.step("kill", lambda: subprocess.run(["taskkill", "/T", "/F", "/PID", str(fake.pid)], capture_output=True))
        actor.join()
        fake.wait()
        if burn:
            burn.kill()
        # всё закончилось: сами собой записи закрылись давно, кнопкой начатую закрывает человек.
        # начатая уже на отсчёте попадает в зависший диск, и закрывает её он
        self.until(self.end + TAIL + (13 if c["помеха"] == "медленный диск" else 7))
        for one in self.live():
            if one["app"].endswith(".exe"):
                self.problems.append(f"созвона нет {time.time() - self.zero - self.end:.0f} с, а запись идёт")
            ask(reco, "stop", id=one["id"])
        reco.wait("call.ended", seconds=8, count=len(reco.events("call.started")))
        reco.quit()

    def guarded(self, do):
        try:
            do()
        except Exception as e:  # noqa: BLE001 — остальные созвоны идут дальше
            self.problems.append(f"{type(e).__name__}: {e}")

    # --- что должно было получиться

    @property
    def lag(self):
        """Насколько позже нашей отметки заработала сама программа: на занятом компьютере это секунды."""
        with (WORK / f"{self.name}.pcm").open("rb") as f:
            return int.from_bytes(f.read(8), "little") / 1000 - self.zero

    def deaf(self, log):
        """Когда голос терялся по известной причине: программа слушает одно устройство, говорит на другом,
        и на обоих чужой звук громче неё. Reco остаётся на первом, с начала записи и до её конца."""
        if self.c["вывод"] != "слушает чужой":
            return []
        found, free = [], free_output()
        for e in log:
            at = rules.moment(e) - self.zero
            if found and found[-1][1] is None and (e["ev"] in ("call.output", "call.ended") or free in e["d"].get("device", "") and e["ev"] == "capture.opened"):
                found[-1][1] = at
            if e["ev"] == "capture.opened" and e["d"]["track"] == "output" and free not in e["d"]["device"]:
                found.append([at, None, False])
            if e["ev"] == "call.echo" and found and found[-1][1] is None and free in e["d"]["device"]:
                found[-1][2] = True
        # переезд занял до трёх секунд — это обычный ход дела, а не потерянный голос
        return [(a - 1, b + 1) for a, b, echo in found if echo and b and b - a > 5]

    def wanted_start(self):
        """С какой секунды созвон обязан писаться."""
        return max([self.did[k][1] for k in ("launch", "allow") if k in self.did], default=0)

    def wanted(self):
        """Промежутки, звук которых обязан остаться, и сколько должно быть записей."""
        c, did, lag = self.c, self.did, self.lag
        end, seam = self.end + lag, [s + lag for s in SEAM]
        if "kill" in did:
            end = did["kill"][0]
        start = self.wanted_start()
        parts = [(start, seam[0]), (seam[1], end)] if self.seam else [(start, end)]
        if c["начало"] == "под «Не записывать»" and "record" in did:
            parts = [(did["record"][1], end)] if did["record"][1] < end else []
        elif "stop" in did and did["stop"][0] < end:
            at, again = did["stop"][0], did["record"][1] if "record" in did else end
            parts = [p for a, b in parts for p in ((a, min(b, at)), (max(a, again), b)) if p[1] - p[0] > 0]
        elif "discard" in did:
            parts = parts[:-1]
        return parts

    def recordings(self):
        found = []
        root = self.reco.home / "meetings"
        for d in sorted(root.iterdir()) if root.exists() else ():
            if (d / "meta.json").exists() and not d.name.startswith(FOLD):
                meta = json.loads((d / "meta.json").read_text("utf-8"))
                began = datetime.fromisoformat(meta["started"]).timestamp() - self.zero
                found.append((d, meta, began, began + meta["duration_seconds"]))
        return sorted(found, key=lambda f: f[2])

    def clicks(self):
        """Когда программа щёлкала: середины щелчков, секунды от начала созвона."""
        raw = (WORK / f"{self.name}.pcm").read_bytes()
        began = int.from_bytes(raw[:8], "little") / 1000 - self.zero
        loud = np.flatnonzero(np.frombuffer(raw[8:8 + (len(raw) - 8) // 2 * 2], "<i2"))
        if not len(loud):
            return []
        cuts = np.flatnonzero(np.diff(loud) > RATE // 4)
        firsts, lasts = np.r_[loud[0], loud[cuts + 1]], np.r_[loud[cuts], loud[-1]]
        return [float(began + (a + b) / 2 / RATE) for a, b in zip(firsts, lasts) if b - a > RATE // 20]

    def check(self, logs, tones, witnesses):
        """Сверяет записи с тем, что было. `logs` — журналы всех созвонов, `tones` — голоса соседей."""
        bad, c = self.problems, self.c
        log, found = logs[self.name], self.recordings()
        shared = rules.common(logs)[self.name]
        # дыры судим по щелчкам: на устройстве, где все замолчали, Windows не отдаёт и тишины
        bad += [f"{rule}: {text}" for rule, text in rules.check_home(self.reco.home, log, ["Своё имя", "Встреча ·"], shared) if rule != rules.HOLES]
        late = "stop" in self.did and self.did["stop"][0] > self.end and "record" in self.did or \
            "record" in self.did and self.did["record"][0] > self.end
        parts, deaf = self.wanted(), self.deaf(log)
        if deaf:
            self.notes.append("известная граница: на обоих устройствах чужой звук громче программы, секунды " + ", ".join(f"{a:.0f}–{b:.0f}" for a, b in deaf))
        count = len(parts) + (c["начало"] == "через секунду после прошлой")
        real = [f for f in found if f[1]["process_family"]]
        if self.seam and "stop" in self.did and self.did["stop"][0] < SEAM[1] + self.lag + 2.5 and len(real) == count - 1 and parts[0][1] == SEAM[0] + self.lag:
            # остановили через миг после перехода: окна новой встречи Reco мог ещё не увидеть
            parts, count = [(parts[0][0], parts[1][1]), *parts[2:]], count - 1
        if self.seam and "discard" in self.did and self.did["discard"][0] < SEAM[1] + self.lag + 0.5 and len(real) == count - 1:
            # «Не сохранять», пока следующая ещё не началась: на экране прошлая встреча, её и убрали
            parts, count = [], count - 1
        since = self.did["discard"][0] - REST[1] - self.lag if "discard" in self.did and c["микрофон"] == "отпускает на время" else 0
        if not self.seam and 0 < since < 17 and len(real) == count + 1 and any(e["ev"] == "call.seam" and e["d"]["by"] == "user" for e in log):
            # микрофон заняли снова только что, и новая ли это встреча, ещё не видно: записанное до перерыва остаётся
            parts, count = [(self.wanted_start(), REST[0] + self.lag)], count + 1
        if len(real) != count and not late:
            bad.append(f"записей {len(real)} вместо {count}: " + ", ".join(f"с {a:.1f} по {b:.1f}, {m['stop_reason']}" for _, m, a, b in real))
        if "title" in self.did and sum(m.get("title") == self.title for _, m, *_ in found) != 1:
            bad.append(f"имя, которое дал человек, стоит в {sum(m.get('title') == self.title for _, m, *_ in found)} записях")
        if not late and len(real) == count:
            for (a, b), (_, m, began, ended) in zip(parts, real[-len(parts):] if parts else []):
                # прошлую запись дописывает зависший диск, и новая начинается после неё
                wait = 5.5 if c["помеха"] == "медленный диск" and c["начало"] == "через секунду после прошлой" else 2.5
                cut = any(x < ended < y for x, y in deaf)
                # пока диск висит, конец созвона некому заметить: в записи останется столько же тишины
                over = {"медленный диск": 7.5, "занят процессор": 4}.get(c["помеха"], 2.5)
                if not -2.5 <= began - a <= wait or not -2.5 <= ended - b <= over and not cut:
                    bad.append(f"запись с {began:.1f} по {ended:.1f} с, а созвон шёл с {a:.1f} по {b:.1f}")
        if c["звук"] != "вывод не виден":
            self.listen(parts, found, logs, tones, witnesses, deaf)

    def listen(self, parts, found, logs, tones, witnesses, deaf):
        hiccups = [(a - self.zero, b - self.zero) for _, a, b in rules.hiccups(self.name, logs)]
        quiet = (self.did["pause"][1] + 0.3, self.did["resume"][0] - 0.3) if "resume" in self.did else (0, 0)
        near = (self.did["pause"][0] - 1, self.did["resume"][1] + 1) if "resume" in self.did else (0, 0)
        sounds = [(began, ended, pcm(d / "call.opus"), m) for d, m, began, ended in found]
        lost, leaked = [], []
        slow = self.c["помеха"] == "медленный диск" and self.c["начало"] == "через секунду после прошлой"
        first = 5.5 if slow else 0
        for t in self.clicks():
            heard = max((level(x, t - began, self.tone) for began, _, x, _ in sounds if began <= t <= began + len(x) / RATE), default=0)
            # новое устройство Windows отдаёт не сразу: обычно до 1,4 с, а когда Reco делит ядро с чужой работой — до 2,5
            settle = 3 if self.c["помеха"] == "занят процессор" else 1.5
            excused = self.c["вывод"] == "сигнал на втором" and t % 4 < 2 or self.c["вывод"] == "переезд" and -1.5 < t - 8 - self.lag < settle
            excused |= any(a - 0.4 <= t <= b + 0.4 for a, b in hiccups) or any(a < t < b for a, b in deaf)
            if any(max(a + 1.5, first) < t < b - 0.6 for a, b in parts) and not near[0] < t < near[1] and heard < LOUD and not excused:
                # чужие записи того же устройства: щелчка нет ни в одной — его не отдала сама Windows
                at = t + self.zero
                others = [level(x, at - a, self.tone) for name, a, x in witnesses if name != self.name and a + 0.5 < at < a + len(x) / RATE - 0.5]
                if self.c["звук"] != "связь" or not others or max(others) >= LOUD:
                    lost.append(round(t, 1))
        for began, _, x, _ in sounds:
            # паузу смотрим по самой записи: программа отдаёт звук Windows раньше, чем он прозвучит
            a, b = (int(max(0, q - began) * RATE) for q in quiet)
            if b > a and (loud := loudest(x[a:b], self.tone)) > LOUD / 3:
                leaked.append(loud)
        if lost:
            self.problems.append(f"щелчки потеряны на секундах {lost}")
        if leaked:
            self.problems.append(f"щелчки на паузе, громкость {leaked}")
        for began, _, x, m in sounds:
            # громкий сигнал после сжатия слышен на всех частотах, а дыру в звуке программы закрывает звук устройства
            clean = m["reco"]["call"]["source"] == "app" and not m["reco"]["call"].get("patched_ms")
            if clean and len(x) and self.c["вывод"] != "сигнал на втором":
                # соседние частоты задевает и свой тон
                foreign = {f: v for f in tones if abs(f - self.tone) > 2 * STEP and (v := loudest(x, f)) > LOUD}
                if foreign:
                    self.problems.append(f"в записи программы чужие голоса: {foreign}")


def swing(x, tone):
    """Размах тона по отрезкам в 80 мс."""
    n = RATE * 80 // 1000
    if len(x) < n:
        return np.zeros(1)
    window = np.hanning(n)
    shape = window * np.exp(-2j * np.pi * tone * np.arange(n) / RATE) * 2 / window.sum()
    starts = np.arange(0, len(x) - n + 1, RATE // 100)
    return np.abs(np.lib.stride_tricks.sliding_window_view(x, n)[starts] @ shape)


def level(x, at, tone):
    """Громкость щелчка. Догоняя часы, Reco играет до 1 % быстрее или медленнее, и тон сдвигается."""
    a, b = (int(max(0, at + d) * RATE) for d in (-0.4, 0.6))
    return max(float(swing(x[a:b], tone * k).max()) for k in (0.994, 1, 1.006))


def loudest(x, tone):
    return round(float(swing(x, tone).max()))


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    seed = int(os.environ.get("RECO_SEED") or random.randrange(1_000_000))
    rng = random.Random(seed)
    stories = [Story(n, c, rng) for n, c in enumerate(cover(rng), 1)]
    chosen = [int(a) for a in sys.argv[1:]]
    print(f"прогон {seed}: созвонов {len(stories)}" + f", из них {len(chosen)}" * bool(chosen), flush=True)
    stories = [s for s in stories if not chosen or s.n in chosen]
    _turn = queue()
    yield_to_call()
    if any(s.c["помеха"] == "идёт расшифровка" for s in stories):
        processing.SOUND = processing.tracks()
    calls = [s for s in stories if s.c["звук"] == "связь"]
    for part in [s for s in stories if s not in calls], calls:
        with ThreadPoolExecutor(JOBS or 12) as pool:
            for story in part:
                pool.submit(story.guarded, story.play)
                time.sleep(0.5)
    logs = {s.name: rules.events(s.reco.home) for s in stories}
    tones = [{s.tone for s in stories if (s in calls) == linked} for linked in (False, True)]
    witnesses = [(s.name, began + s.zero, pcm(d / "call.opus")) for s in calls for d, m, began, _ in s.recordings()
                 if m["reco"]["call"]["source"].startswith("output")]
    with ThreadPoolExecutor(os.cpu_count()) as pool:
        list(pool.map(lambda s: s.guarded(lambda: s.check(logs, tones[s in calls], witnesses)), stories))
    for s in stories:
        print("✗" if s.problems else "✓", s, *(f"\n    {p}" for p in s.problems + s.notes), flush=True)
    failed = [s.n for s in stories if s.problems]
    print(f"{'✗' if failed else '✓'} прогон {seed}: созвонов {len(stories)}, с нарушениями {len(failed)}")
    if failed:
        print(f"Повтор: RECO_SEED={seed} python tools/check_random.py {' '.join(map(str, failed))}\nФайлы для разбора: {WORK}")
        sys.exit(1)
    shutil.rmtree(WORK)


if __name__ == "__main__":
    main()
