"""Общие правила: что верно после любого сценария, о чём бы он ни был.

    python tools/rules.py ПАПКА_ПРОГОНА [ЕЩЁ ...]

Папка прогона — `target/check-…`, внутри по папке на сценарий. Проверки вызывают `check` сами, когда всё закончилось.
"""
import json
import pathlib
import re
import subprocess
import sys
from collections import Counter
from datetime import datetime

import numpy as np

RATE = 16_000
LEFT = "осталось"
SHAPE = "дорожки"
HOLES = "дыры"
ERRORS = "ошибки"
CALLS = "созвоны"
WORDS = "слова"

# чего сценарий добивается нарочно: в остальном правила для него те же
MEANT = {
    "stall": {HOLES}, "kill": {CALLS}, "seized": {HOLES}, "starved": {HOLES}, "busy": {HOLES},
    "fail": {ERRORS, CALLS, HOLES}, "spoiled": {LEFT, ERRORS, CALLS}, "dozed": {HOLES}, "crowded": {HOLES},
    "disk": {ERRORS, CALLS, HOLES}, "lost": {ERRORS, CALLS, HOLES}, "closed": {ERRORS}, "speech-kill": {ERRORS}, "absent": {ERRORS}, **{f"dead{n}": {CALLS, HOLES} for n in range(100)},
}
# столько тишины посреди записи бывает законно: программа делает паузы между звуками
START_MS = 700
# после конца созвона на дорожке остаётся ожидание, `tail_seconds` настоящих настроек — 10
TAIL_S = 12


def events(home):
    found = []
    for path in sorted((home / "logs").glob("*.jsonl")):
        for line in path.read_text("utf-8").splitlines():
            try:
                found.append(json.loads(line))
            except ValueError:
                pass  # процесс убит на середине строки
    return found


def late(log, track):
    """Тишина до первого звука, мс. Bluetooth просыпается дольше секунды, и всё это время Windows не отвечает никому."""
    return max([e["d"]["filled_ms"] for e in log if e["ev"] == "capture.late" and e["d"]["track"] == track], default=0)


def ended(log, track, length):
    """Тишина в хвосте, мс: программа закрыла звук, и пакеты перестали идти до самого конца записи."""
    packets = [e["d"] for e in log if e["ev"] == "capture.packets" and e["d"]["track"] == track]
    return max(0, length - packets[-1]["at_ms"]) if packets and not packets[-1]["coming"] else 0


def idle(log, track):
    """Сколько на устройстве никто не играл, мс: тогда Windows не отдаёт и тишины. У звука программы такого не бывает."""
    total, since = 0, None
    for e in log:
        if track != "app" and e["ev"] == "capture.packets" and e["d"]["track"] == track:
            if e["d"]["coming"] and since is not None:
                total += e["d"]["at_ms"] - since
            since = None if e["d"]["coming"] else e["d"]["at_ms"]
    return max(0, total)


def moment(e):
    return datetime.fromisoformat(e["t"]).timestamp()


def holes(log, *kinds):
    """Дыры в звуке: `(дорожка, начало, конец)`, секунды Unix."""
    found = ((e["d"]["track"], moment(e), e["d"]["filled_ms"]) for e in log if e["ev"] in kinds)
    return [(track, at - ms / 1000, at) for track, at, ms in found]


def hiccups(name, logs):
    """Дыры, которые в тот же миг были и в чужой записи: заминка звуковой службы Windows. Длина у соседей
    немного разная, а кто-то в это время только открывал устройство."""
    others = [h for n, log in logs.items() if n != name for h in holes(log, "capture.gap", "capture.late")]
    return [(track, a, b) for track, a, b in holes(logs[name], "capture.gap")
            if b - a > 0.1 and any(min(b, d) - max(a, c) >= 0.7 * (b - a) for _, c, d in others)]


def common(logs):
    """Сколько таких дыр в каждой записи, мс по дорожкам."""
    found = {name: Counter() for name in logs}
    for name in logs:
        for track, a, b in hiccups(name, logs):
            found[name][track] += round((b - a) * 1000)
    return found


def samples(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-f", "s16le", "-ar", str(RATE), "-"], capture_output=True)
    return None if raw.returncode or raw.stderr else len(np.frombuffer(raw.stdout, "<i2"))


def check_home(home, log, words=(), shared=Counter()):
    """Нарушения одной папки: `(правило, что не так)`. `shared` — общие провалы из `common`."""
    root, bad = home / "meetings" if (home / "meetings").is_dir() else home, []
    folders = [d for d in root.iterdir() if d.is_dir() and re.match(r"\d{4}\.\d\d\.\d\d", d.name)] if root.is_dir() else []
    for d in root.iterdir() if root.is_dir() else ():
        if d.name.endswith(".tmp") or d.is_dir() and d not in folders and d.name.startswith("."):
            bad.append((LEFT, f"лишнее в папке записей: {d.name}"))
    for d in folders:
        inside = [p.name for p in d.iterdir()]
        bad += [(LEFT, f"{d.name}: {n}") for n in inside if n == ".recording.json" or n.endswith(".tmp")]
        if "meta.json" not in inside:
            bad.append((LEFT, f"{d.name}: нет meta.json"))
            continue
        meta = json.loads((d / "meta.json").read_text("utf-8"))
        lengths = {}
        for name in ("mic.opus", "call.opus"):
            lengths[name] = samples(d / name) if (d / name).exists() else None
            if lengths[name] is None:
                bad.append((SHAPE, f"{d.name}: {name} не читается"))
        saved = meta.get("stop_reason") == "recovered"
        if None not in lengths.values() and not saved:  # у спасённой записи каждая дорожка цела до своего последнего сброса
            mic, call = lengths.values()
            if abs(mic - call) > RATE * 0.03:
                bad.append((SHAPE, f"{d.name}: дорожки расходятся на {abs(mic - call) * 1000 / RATE:.0f} мс"))
            if not -1.1 <= mic / RATE - meta["duration_seconds"] <= TAIL_S:
                bad.append((SHAPE, f"{d.name}: в meta.json {meta['duration_seconds']} с, на дорожке {mic / RATE:.1f}"))
        reco = meta.get("reco") or {}
        if saved or "mic" not in reco:
            continue
        # другой захват звонка запасной: пишется только тот, что выбран
        used = "app" if reco["call"]["source"] == "app" else "output"
        for name, track, line in ("микрофон", "mic", reco["mic"]["capture"]), ("звонок", used, reco["call"].get(used)):
            patched = reco["call"].get("patched_ms", 0) if track == "app" else 0
            length = (lengths["mic.opus" if track == "mic" else "call.opus"] or 0) * 1000 // RATE
            known = patched + late(log, track) + ended(log, track, length) + idle(log, track) + shared[track]
            if line and (line["dropped_ms"] > 100 or line["filled_ms"] - known > START_MS):
                bad.append((HOLES, f"{d.name}, {name}: вставлено {line['filled_ms']} мс, выброшено {line['dropped_ms']}, разрывов {line['jumps']}"))
    bad += [(ERRORS, f"{e['ev']}: {e['d'].get('text', '')}") for e in log if e["lvl"] == "error"]
    count = lambda name: sum(e["ev"] == name for e in log)
    if log and count("call.started") != count("call.ended") + count("call.failed"):
        bad.append((CALLS, f"начато {count('call.started')}, закончено {count('call.ended')}"))
    text = json.dumps(log, ensure_ascii=False)
    bad += [(WORDS, f"в журнале есть «{w}»") for w in words if w in text]
    return bad


def check(work, words=()):
    """Все папки прогона, кроме нарочных сбоев. Возвращает `(сколько проверено, нарушения строками)`."""
    homes = [d for d in sorted(pathlib.Path(work).iterdir()) if (d / "logs").is_dir()]
    words = [*words, pathlib.Path.home().name]
    logs = {h.name: events(h) for h in homes}
    shared = common(logs)
    found = [(h.name, rule, text) for h in homes for rule, text in check_home(h, logs[h.name], words, shared[h.name])
             if rule not in MEANT.get(h.name, ())]
    return len(homes), [f"{name}, {rule}: {text}" for name, rule, text in found]


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    failed = False
    for work in sys.argv[1:]:
        homes, lines = check(work)
        failed |= bool(lines)
        print(f"{'✗' if lines else '✓'} {pathlib.Path(work).name}: папок {homes}, нарушений {len(lines)}")
        print("".join(f"  {line}\n" for line in lines), end="")
    sys.exit(failed)
