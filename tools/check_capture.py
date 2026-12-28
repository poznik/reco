# /// script
# requires-python = ">=3.11"
# dependencies = ["numpy"]
# ///
"""Проверка захвата на этом ПК с поддельными созвонами, около 70 секунд.

    cargo build --release && uv run tools/check_capture.py

Играет очень тихие щелчки. Микрофон открывается, его звук в файлы не пишется.
Нужен ffmpeg. Почти все сценарии идут одновременно, у каждого своя копия программы.

Только часть: `check_capture.py "процесс убит" "эхо чужого звука"`. На другом ПК помогают переменные:
RECO_JOBS — сколько сценариев одновременно, RECO_MIC и RECO_OUTPUT — часть имени микрофона и вывода вместо
выбранных в Windows, RECO_FREE — второй вывод, на котором никто не играет. Их понимают и остальные проверки
с подставным созвоном.
"""
import ctypes
import json
import os
import pathlib
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timedelta
from concurrent.futures import ThreadPoolExecutor

import numpy as np

import analyze
import rules

sys.stdout.reconfigure(encoding="utf-8")
ROOT = pathlib.Path(__file__).resolve().parent.parent
# своя копия программ не даёт соседней сборке сломать идущую проверку
BIN = pathlib.Path(os.environ.get("RECO_BIN") or ROOT / "target" / "release")
WORK = pathlib.Path(tempfile.mkdtemp(prefix="check-", dir=ROOT / "target"))
RATE = 16_000
# темы настоящих встреч в папки проверок попадать не должны
os.environ["RECO_CALENDAR_PIPE"] = f"reco-{WORK.name}"
JOBS, MIC, OUTPUT = int(os.environ.get("RECO_JOBS") or 0), os.environ.get("RECO_MIC"), os.environ.get("RECO_OUTPUT")
# вместо микрофона пишется вывод, на котором играют проверки: звук комнаты в файлы не попадает
NO_ROOM = ["--mic-from", OUTPUT] if OUTPUT else ["--mic-from-output"]


def app(name):
    exe = WORK / f"fake-{name}.exe"
    shutil.copy2(BIN / "fake-call.exe", exe)
    return exe


def watch(name, exes, seconds, *extra):
    out = WORK / name
    out.mkdir()
    log = open(WORK / f"{name}.log", "w", encoding="utf-8")
    args = [BIN / "reco-probe.exe", "watch", "--apps", ",".join(e.name for e in exes), "--out", out,
            "--seconds", seconds, *NO_ROOM, *extra]
    process = subprocess.Popen([str(a) for a in args], stdout=log, stderr=log)
    time.sleep(0.7)
    return out, process


def call(exe, seconds, *extra):
    log = open(exe.with_suffix(".log"), "w", encoding="utf-8")
    extra = list(map(str, extra))
    # `--run` обязан остаться последним
    own = [a for key, name in (("--mic", MIC), ("--output", OUTPUT)) if name and key not in extra for a in (key, name)]
    return subprocess.Popen([str(exe), str(seconds), *own, *extra], stderr=log)


def meetings(out):
    return [(d, json.loads((d / "meta.json").read_text("utf-8"))) for d in sorted(out.iterdir()) if (d / "meta.json").exists()]


def only(out):
    found = meetings(out)
    assert len(found) == 1, f"записей {len(found)} вместо одной"
    return found[0]


def pcm(path):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "s16le", "-ar", str(RATE), "-"],
                         capture_output=True, check=True).stdout
    return np.frombuffer(raw, "<i2").astype(np.float32)


def offsets(folder):
    """Сдвиг дорожки микрофона относительно звонка по секундам, мс."""
    mic, voice = pcm(folder / "mic.opus"), pcm(folder / "call.opus")
    span, found = RATE // 5, []
    for start in range(RATE, min(len(mic), len(voice)) - 2 * RATE, RATE):
        ref = voice[start:start + RATE]
        part = mic[start - span:start + RATE + span]
        size = 1 << (len(part) + len(ref)).bit_length()
        corr = np.fft.irfft(np.fft.rfft(part, size) * np.conj(np.fft.rfft(ref, size)), size)[:2 * span + 1]
        found.append((int(np.argmax(corr)) - span) * 1000 / RATE)
    return np.array(found)


def align():
    exe = app("align")
    out, probe = watch("align", [exe], 32, "--tail", 2)
    call(exe, 28).wait()
    probe.wait(20)
    folder, meta = only(out)
    r, ms = meta["reco"], offsets(folder)
    third = len(ms) // 3
    assert not r["warnings"] and r["heard_seconds"]["call"] >= 25, r
    text = (f"сдвиг {np.median(ms):+.1f} мс, от {ms.min():+.1f} до {ms.max():+.1f}, начало {np.median(ms[:third]):+.1f}, "
            f"конец {np.median(ms[-third:]):+.1f}; поправка часов {r['mic']['capture']['drift_samples']}/{r['call']['app']['drift_samples']} отсчётов; "
            f"процессор {r['process']['cpu_ms'] / meta['duration_seconds'] / 10:.1f} % ядра, "
            f"память {r['process']['in_ram_mb']:.1f} МБ в ОЗУ, {r['process']['private_mb']:.1f} МБ выделено")
    assert r["call"]["source"] == "app", r["call"]
    assert abs(r["heard_seconds"]["app"] - 28) <= 1, r["heard_seconds"]
    assert r["call"]["app"]["jumps"] == 0 and r["mic"]["capture"]["jumps"] <= 1, f"разрывы: {r}"
    assert r["call"]["app"]["filled_ms"] < 300, f"потерян звук программы: {r['call']}"
    assert np.abs(ms).max() <= 30, text
    return text


def killed():
    exe = app("kill")
    out, probe = watch("kill", [exe], 40)
    started = time.monotonic()
    fake = call(exe, 16, "--silent")
    time.sleep(12)
    probe.kill()
    probe.wait()
    real = time.monotonic() - started
    assert not meetings(out), "оборванная запись выглядит готовой"
    text = subprocess.run([str(BIN / "reco-probe.exe"), "recover", str(out)], capture_output=True, encoding="utf-8").stdout
    fake.kill()
    folder, meta = only(out)
    assert not (folder / ".recording.json").exists() and meta["stop_reason"] == "recovered"
    kept = float(re.search(r"([\d.]+) с$", text.strip()).group(1))
    assert real - kept <= 5, f"потеряно {real - kept:.1f} с"
    pcm(folder / "call.opus")
    return f"писали {real:.1f} с, сохранилось {kept:.1f} с"


def two():
    a, b = app("two-a"), app("two-b")
    out, probe = watch("two", [a, b], 20, "--tail", 2)
    fakes = [call(a, 14, "--silent"), call(b, 14, "--silent")]
    probe.wait(30)
    [f.wait() for f in fakes]
    names = sorted(m["process_family"] for _, m in meetings(out))
    assert names == [a.name, b.name], names
    return "две отдельные записи"


def released():
    exe = app("release")
    out, probe = watch("release", [exe], 24, "--tail", 3, "--min", 2)
    call(exe, 18, "--release-mic", 4).wait()
    probe.wait(20)
    _, meta = only(out)
    assert 16 <= meta["duration_seconds"] <= 19, meta
    return f"микрофон отпущен на 4-й секунде, звук шёл 18 с, запись {meta['duration_seconds']} с"


def ended():
    exe = app("end")
    out, probe = watch("end", [exe], 24, "--tail", 3, "--min", 2)
    call(exe, 16, "--release-mic", 6, "--silent").wait()
    probe.wait(20)
    _, meta = only(out)
    assert meta["stop_reason"] == "call-ended" and 5 <= meta["duration_seconds"] <= 7, (
        meta["duration_seconds"], exe.with_suffix(".log").read_text("utf-8"), (WORK / "end.log").read_text("utf-8"))
    assert any("программа по данным Windows" in w for w in meta["reco"]["warnings"]), meta["reco"]
    return f"микрофон отпущен на 6-й секунде в тишине, запись {meta['duration_seconds']} с"


def fallback(name, quiet, speech, watch_options=(), call_options=()):
    """Программа молчит, потом говорит, рядом всё время шумят другие. Захват программы её не слышит."""
    exe = app(name)
    out, probe = watch(name, [exe], quiet + speech + 4, "--tail", 2, "--min", 2, *watch_options)
    call(exe, quiet + speech, "--sound-after", quiet, *call_options).wait()
    probe.wait(20)
    folder, meta = only(out)
    r = meta["reco"]
    switched = [e["at_ms"] / 1000 for e in r["events"] if e["event"] == "output-fallback"]
    assert len(switched) == 1 and r["call"]["source"] == "output" and not r["warnings"], r
    assert r["heard_seconds"]["others"], "рядом никто не шумел, сценарий ничего не доказал"
    loud = np.flatnonzero(np.abs(pcm(folder / "call.opus")) > 15) / RATE
    first, last = loud[0], loud[-1]
    # запись стартует на доли секунды позже программы, щелчки идут в начале каждой её секунды
    assert quiet - 1.5 <= first <= quiet + 0.2, f"звук с {first:.2f} с: потеряно начало или попал чужой"
    assert last - first >= speech - 1.2 and r["heard_seconds"]["call"] >= speech - 1, (first, last, r["heard_seconds"])
    return f"замечено на {switched[0]:.1f} с, звук программы с {first:.1f} по {last:.1f} с, чужого до него нет"


def stalled():
    """Диск не отвечает 5 секунд, как на живой встрече 2026-12-23: звук обязан дождаться в памяти."""
    exe = app("stall")
    out, probe = watch("stall", [exe], 22, "--tail", 2, "--break-capture", "--stall", 5000)
    call(exe, 18).wait()
    probe.wait(20)
    folder, meta = only(out)
    r = meta["reco"]
    for name, capture in ("mic", r["mic"]["capture"]), ("call", r["call"]["output"]):
        assert capture["jumps"] == 0 and capture["filled_ms"] < 500, (name, capture)
        track = np.abs(pcm(folder / f"{name}.opus"))
        seconds = [int(track[i:i + RATE].max()) for i in range(0, 16 * RATE, RATE)]
        assert min(seconds) > 60, f"{name}: пусто на секундах {[i for i, s in enumerate(seconds) if s <= 60]}"
    return f"ждали {r['slowest_ms']['disk'] / 1000:.1f} с, на обеих дорожках звук в каждой из 16 секунд"


def broken():
    return fallback("broken", 8, 10, ["--break-capture"])


def communications():
    """Так выводят голос Teams и Elseconf: Windows не отдаёт его в захват программы."""
    # наушники Bluetooth для разговора переходят в другой режим и открываются не всегда, поэтому лучше второй вывод
    free = os.environ.get("RECO_FREE")
    where = ["--output", free] if free else []
    noise = call(app("noise"), 14, *where)
    try:
        return fallback("comm", 4, 6, ["--mic-from", free] if free else [], ["--category", 3, *where])
    finally:
        noise.wait(20)


def blind():
    exe = app("blind")
    out, probe = watch("blind", [exe], 26, "--tail", 2)
    call(exe, 22, "--no-output").wait()
    probe.wait(20)
    _, meta = only(out)
    r = meta["reco"]
    assert meta["system_audio"] == "all" and r["call"]["source"] == "output-blind" and r["warnings"], r
    return f"пишем устройство целиком с {r['events'][0]['at_ms'] / 1000:.0f}-й секунды, предупреждение есть"


def listed():
    """Выводы этого ПК: пометка и имя."""
    listing = subprocess.run([BIN / "fake-call.exe", "outputs"], capture_output=True, encoding="utf-8", check=True).stdout
    return [line.split("\t") for line in listing.splitlines()]


def is_main(mark, name):
    return OUTPUT in name if OUTPUT else "+" in mark


def free_output():
    """Имя вывода, на котором никто не играет. Единственный вывод свободным не бывает, даже если назван в RECO_FREE."""
    named = os.environ.get("RECO_FREE")
    return next((name for mark, name in listed() if (named in name if named else not mark) and not is_main(mark, name)), None)


def main_output():
    """Имя вывода, на котором играют проверки."""
    return OUTPUT or next(name for mark, name in listed() if is_main(mark, name))


def seized():
    """Программа забрала устройство в монопольном режиме, запись идёт без него и подхватывает его потом."""
    if not (free := free_output()):
        return "пропущено: нет свободного вывода"
    exe, holder = app("seized"), app("holder")
    out, probe = watch("seized", [exe], 18, "--tail", 2, "--min", 2, "--mic-from", free)
    # вместо микрофона запись открывает свободный вывод, поэтому занят и он
    held = call(holder, 8, "--no-mic", "--no-output", "--seize", free)
    time.sleep(1)
    call(exe, 13, "--seize-mic").wait()
    probe.wait(20)
    if "0x88890008" in (WORK / "fake-seized.log").read_text("utf-8") + (WORK / "fake-holder.log").read_text("utf-8"):
        shutil.rmtree(out)
        return "пропущено: устройства этого ПК не дают занять себя целиком"
    assert held.returncode is None or held.returncode == 0, (WORK / "fake-holder.log").read_text("utf-8")
    folder, meta = only(out)
    r = meta["reco"]
    failures, seconds = r["mic"]["capture"]["failures"], len(pcm(folder / "mic.opus")) / RATE
    assert failures >= 5, f"устройство не было занято: {r['mic']}"
    assert abs(seconds - meta["duration_seconds"]) <= 1 and r["heard_seconds"]["call"] >= 11, r
    down = r["mic"]["capture"]["down_ms"] / 1000
    assert 5 <= down <= 10 and any("микрофон не открывался" in w for w in r["warnings"]), (down, r["warnings"])
    log = "".join(p.read_text("utf-8") for p in (out / "logs").glob("*.jsonl"))
    assert log.count("Твоего голоса нет в записи") == 1, "человеку не сказали, что его голоса нет"
    return f"микрофона не было {down:.0f} с, собеседники записаны, человеку сказано один раз"


def beeps():
    """Программа играет голоса на одном устройстве, а короткие громкие сигналы на другом: запись никуда не переходит."""
    if not (free := free_output()):
        return "пропущено: нет свободного вывода"
    exe = app("beeps")
    out, probe = watch("beeps", [exe], 20, "--tail", 2, "--min", 2)
    call(exe, 16, "--beep-to", free, "--beep-at", 5).wait()
    probe.wait(30)
    folder, meta = only(out)
    r, sound = meta["reco"], np.abs(pcm(folder / "call.opus"))
    moves = [e for e in r["events"] if e["event"] == "output-switched"]
    assert not moves and r["call"]["output"]["jumps"] == 0, (moves, r["call"]["output"])
    # пока просыпается второе устройство, Windows не отдаёт звук программы до секунды
    empty = [i for i in range(1, 15) if sound[i * RATE:(i + 1) * RATE].max() <= 60]
    assert not empty, f"голос пропал на секундах {empty}: {r['call']}"
    return f"три сигнала на втором устройстве, переходов нет, голос цел, закрыто дыр {r['call']['patched_ms']} мс"


def echo():
    """Программа слушает монитор, чтобы давить эхо, и молчит, а там играет музыка: запись остаётся с голосами."""
    if not (free := free_output()):
        return "пропущено: нет свободного вывода"
    exe, music, voice = app("echo"), app("echo-music"), WORK / "echo.pcm"
    # голос, десять секунд тишины, снова голос
    noise = np.random.default_rng(1).integers(-1500, 1500, 48_000 * 20).astype("<i2")
    noise[48_000 * 4:48_000 * 14] = 0
    voice.write_bytes(noise.tobytes())
    out, probe = watch("echo", [exe], 24, "--tail", 2, "--min", 2)
    played = call(music, 20, "--no-mic")
    call(exe, 19, "--output", free, "--listens", main_output(), "--listens-at", 3, "--voice", voice).wait()
    probe.wait(30)
    played.wait()
    folder, meta = only(out)
    r, sound = meta["reco"], np.abs(pcm(folder / "call.opus"))
    # в первую секунду запись ещё ищет устройство программы, если оно не то, что выбрано в Windows,
    # а после 19-й программа уже вышла и закрывает свои выводы по одному
    moves = [e["at_ms"] for e in r["events"] if e["event"] == "output-switched"]
    assert not [at for at in moves if 1000 < at < 19_000] and r["call"]["output"]["jumps"] <= len(moves), (moves, r["call"]["output"])
    log = "".join(p.read_text("utf-8") for p in (out / "logs").glob("*.jsonl"))
    assert log.count("call.echo") == 1, "эхо в журнале не названо"
    parts = [sound[int(a * RATE):int(b * RATE)].max() for a, b in ((1, 3), (6, 12), (15, 17))]
    assert parts[0] > 500 and parts[2] > 500 and parts[1] < 50, parts
    assert r["call"]["source"] == "app", f"эхо приняли за голос, которого захват не слышит: {r['call']['source']}"
    return "музыка на мониторе 10 с, переходов нет, голос до и после неё записан"


def short():
    exe = app("short")
    out, probe = watch("short", [exe], 12, "--tail", 2, "--min", 10)
    call(exe, 4, "--silent").wait()
    probe.wait(20)
    assert [p.name for p in out.iterdir()] == ["logs"], "короткая запись осталась"
    return "созвон на 4 с не сохранён"


def deaf():
    """События Windows о микрофонах не приходят: созвон находит сверка раз в 10 секунд, а конец его — раз в 2."""
    exe = app("deaf")
    out, probe = watch("deaf", [exe], 26, "--tail", 2, "--min", 2, "--deaf")
    began = time.time()
    call(exe, 14, "--silent").wait()
    probe.wait(40)
    _, meta = only(out)
    late = datetime.fromisoformat(meta["started"]).timestamp() - began
    extra = late + meta["duration_seconds"] - 14
    assert 5 <= late <= 11 and -1 <= extra <= 6, (late, extra)
    return f"запись началась через {late:.0f} с после начала созвона и закончилась через {max(extra, 0):.0f} с после его конца"


def idle():
    _, probe = watch("idle", [app("idle")], 25)
    probe.wait(60)
    return (WORK / "idle.log").read_text("utf-8").strip().splitlines()[-1].split("Итог ")[1]


def starved():
    """Reco и бесконечный цикл делят одно ядро."""
    def pin(process):
        assert ctypes.windll.kernel32.SetProcessAffinityMask(ctypes.c_void_p(int(process._handle)), 1 << min(14, os.cpu_count() - 1))
    exe = app("busy")
    out, probe = watch("busy", [exe], 22, "--tail", 2)
    burn = subprocess.Popen([sys.executable, "-c", "import time\nt=time.time()+20\nwhile time.time()<t: pass"])
    pin(probe)
    pin(burn)
    call(exe, 16).wait()
    probe.wait(30)
    burn.kill()
    _, meta = only(out)
    r = meta["reco"]["call"]["app"]
    # на занятом ядре устройство открывается дольше, это не потеря посреди созвона
    late = rules.late(rules.events(out), "app")
    assert r["jumps"] <= 1 and r["filled_ms"] - late < 300, (r, late)
    return f"разрывов {r['jumps']}, вставлено тишины {r['filled_ms']} мс"


CHECKS = {"расхождение дорожек": align, "процесс убит": killed, "два созвона": two, "говорят без нашего микрофона": released,
          "конец созвона": ended, "захват сломан": broken, "диск завис": stalled, "вывод программы не виден": blind, "короткий созвон": short, "сигнал на другом устройстве": beeps, "эхо чужого звука": echo, "простой": idle, "ядро занято": starved}


def journal():
    """Разбор журнала обязан назвать каждый нарочный сбой и промолчать об исправной записи."""
    since = datetime.now().astimezone() - timedelta(minutes=10)
    expected = {"align": None, "echo": None, "kill": "без нормальной остановки", "stall": "ждала диск, раз: 1, дольше всего 5",
                "blind": "Windows не показывает вывод программы", "short": "короткая запись удалена", "seized": "захват mic не работал, ошибка 0x8889000a", "two": "полная тишина за всю запись",
                "deaf": "о микрофоне узнали только при сверке"}
    size = 0
    for name, text in expected.items():
        if name in ("seized", "echo") and not (WORK / name).exists():
            continue  # сценарий пропущен: не нашлось свободного вывода
        runs, _, found, _ = analyze.analyze(WORK / name, since, tests=True)
        # Windows изредка теряет это событие, на запись оно не влияет
        lines = [f"{kind} {what}" for kind, _, what, _ in found if "об отпущенном микрофоне" not in what]
        size += sum(len(r.events) for r in runs)
        if float(os.environ.get("RECO_SLOW") or 1) > 1:
            # цель по процессору задана для обычного ПК, а слабый под несколькими проверками сразу её не держит
            lines = [x for x in lines if "% ядра, цель" not in x]
        if text is None:
            assert runs and not lines, f"{name}: лишние замечания {lines}"
        else:
            assert any(text in line for line in lines), f"{name}: не найдено «{text}», есть {lines}"
    logs = "".join(p.read_text("utf-8") for p in WORK.glob("*/logs/*.jsonl"))
    assert pathlib.Path.home().name not in logs, "в журнал попало имя пользователя"
    events = [json.loads(line)["d"] for p in WORK.glob("*/logs/*.jsonl") if p.parts[-3] != "deaf"
              for line in p.read_text("utf-8").splitlines() if '"mic.missed"' in line]
    assert not [d for d in events if d["came"] or d["blind"]], f"о занятом микрофоне узнали только при сверке: {events}"
    return (f"событий {size}, все нарочные сбои найдены, об исправной записи замечаний нет; "
            f"Windows промолчала об отпущенном микрофоне, раз: {len(events)}")


# открытый звук связи приглушает остальные программы, поэтому этот сценарий идёт отдельно
ALONE = {"звук связи": communications, "события не приходят": deaf}
# другим проверкам нужен свободный микрофон
SEIZED = {"микрофон занят монопольно": seized}
AFTER = {"разбор журнала": journal}


def yield_to_call():
    """Проверки щёлкают в наушники и открывают окна: во время настоящего созвона им не место."""
    text = subprocess.run([str(BIN / "reco-probe.exe"), "list"], capture_output=True, encoding="utf-8", check=True).stdout
    # NVIDIA Broadcast держит настоящий микрофон за того, кто занял её виртуальный, а его список назовёт сам
    ours = ("fake-", "NVIDIA Broadcast.exe")
    busy = sorted({line.split(" (")[0] for line in text.splitlines() if "микрофон держит" in line and not line.startswith(ours)})
    if busy:
        print(f"✗ остановлено: идёт созвон, микрофон держат {', '.join(busy)}. Остальное не проверено, повтори после него")
        sys.exit(2)


def queue():
    """Проверки из соседних сессий и копий репозитория делят звук и процессор и сбивают друг друга: ждём очереди."""
    turn = socket.socket()
    for waited in range(900):
        try:
            turn.bind(("127.0.0.1", 47_163))
            return turn  # место свободно, пока жив этот процесс
        except OSError:
            if not waited:
                print("жду: идёт другая проверка", flush=True)
            time.sleep(1)
    sys.exit("✗ остановлено: другая проверка не кончилась за 15 минут")


def run(*stages, common=False):
    """Сценарии одной ступени идут одновременно, ступени — по очереди. Имена в командной строке оставляют только их.

    `common` — в конце сверить все записи с общими правилами из rules.py.
    """
    if chosen := [a for a in sys.argv[1:] if any(a in checks for checks in stages)]:
        stages = [part for checks in stages if (part := {name: checks[name] for name in checks if name in chosen})]
    failed, _turn = 0, queue()
    for checks in stages:
        yield_to_call()
        with ThreadPoolExecutor(min(JOBS or len(checks), len(checks))) as pool:
            jobs = {name: pool.submit(check) for name, check in checks.items()}
            for name, job in jobs.items():
                try:
                    print(f"✓ {name}: {job.result()}", flush=True)
                except Exception as e:  # noqa: BLE001 — показываем все сценарии
                    failed += 1
                    print(f"✗ {name}: {type(e).__name__}: {e}", flush=True)
    if common:
        homes, broken = rules.check(WORK)
        failed += len(broken)
        print(f"{'✗' if broken else '✓'} общие правила: папок {homes}, нарушений {len(broken)}", *broken, sep="\n  ", flush=True)
    if failed:
        print(f"Файлы для разбора: {WORK}")
        sys.exit(1)
    shutil.rmtree(WORK)


if __name__ == "__main__":
    run(CHECKS, ALONE, SEIZED, AFTER, common=True)
