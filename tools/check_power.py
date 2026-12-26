"""Настоящий сон, перевод часов, перезапуск службы звука и перезагрузка. Только на отдельном компьютере: задевает все его программы.

    python tools/power.py 900            — с правами администратора, живёт рядом
    python tools/check_power.py [звук | часы]
    python tools/check_power.py сон            — разбуди компьютер клавишей: позже 2 минут — долгий сон, раньше — короткий
    python tools/check_power.py перезагрузка, после входа — python tools/check_power.py после

Сон современный (S0): гаснет экран, и Windows замораживает программы сеанса. Сети в это время почти нет.
Устройства выбираются теми же переменными, что в check_capture.py. Звук микрофона в файлы не пишется.
"""
import ctypes
import json
import pathlib
import subprocess
import sys
import time

import check_processing
import power
import rules
from check_capture import WORK, app, call, run
from check_tray import Reco

ROOT = pathlib.Path(__file__).resolve().parent.parent
kernel32 = ctypes.WinDLL("kernel32")
kernel32.GetTickCount64.restype = ctypes.c_ulonglong


def opened(exe):
    """Сколько раз программа открывала звук."""
    return 1 + exe.with_suffix(".log").read_text("utf-8").count("звук оборвался")


def records(reco):
    return [(m["duration_seconds"], m["stop_reason"]) for _, m in reco.saved()]


def troubles(reco):
    """Предупреждения и ошибки журнала по порядку, без повторов подряд."""
    found = [f"{e['ev']}: {e['d'].get('text', '')}".rstrip(": ") for e in reco.events() if e["lvl"] in ("warn", "error")]
    return [t for i, t in enumerate(found) if not i or found[i - 1] != t]


def caught(reco, exe, seconds=6):
    """Через сколько секунд после начала созвона пошла запись."""
    before, began = len(reco.events("call.started")), time.time()
    fake = call(exe, seconds)
    reco.wait("call.started", 10, count=before + 1)
    late = rules.moment(reco.events("call.started")[-1]) - began
    fake.wait()
    reco.wait("call.ended", 20, count=before + 1)
    return late


def audio():
    """Служба звука перезапустилась посреди созвона: он пишется дальше, а следующий пойман без перезапуска Reco."""
    busy, still = app("audio-busy"), app("audio-still")
    writes, waits = Reco("audio", [busy], tail_seconds=8), Reco("audio-idle", [still])
    program = call(busy, 36, "--reopen")
    writes.wait("call.started")
    time.sleep(9)
    began = time.perf_counter()
    power.ask("audio")
    took = time.perf_counter() - began
    time.sleep(4)
    late = caught(waits, still)
    program.wait()
    writes.wait("call.ended", 20)
    opens = opened(busy)
    again = caught(writes, busy)
    writes.quit(), waits.quit()
    found, idle = records(writes), records(waits)
    text = (f"служба перезапускалась {took:.1f} с, программа открывала звук {opens} раза, записи {found}, "
            f"новый созвон пойман за {late:.1f} и {again:.1f} с; журнал: {troubles(writes)}, без созвона: {troubles(waits)}")
    assert opens > 1 and len(found) == 2 and 32 <= found[0][0] <= 38 and len(idle) == 1 and max(late, again) < 3, text
    return text


def clock():
    """Часы ушли вперёд на час и назад на два посреди созвона: длина верна, встречи не путаются."""
    exe = app("clock")
    reco = Reco("clock", [exe])
    try:
        fake = call(exe, 32)
        reco.wait("call.started")
        for shift in 3600, -3600, 0:
            time.sleep(8)
            power.ask("clock", shift)
        fake.wait()
        reco.wait("call.ended", 20)
        power.ask("clock", -3600)
        caught(reco, exe)
    finally:
        power.ask("clock", 0)
    caught(reco, exe)
    reco.quit()
    found = [(d.name, m["started"][11:19], m["ended"][11:19], m["duration_seconds"], m["stop_reason"]) for d, m in reco.saved()]
    text = f"записи {found}, журнал: {troubles(reco)}"
    assert len(found) == 3 and sorted(round(f[3]) for f in found)[-1] in range(30, 34), text
    assert all(m["started"] <= m["ended"] for _, m in reco.saved()), text
    return text


def counted():
    """Сколько секунд Windows считает сном с загрузки: столько видит и Reco."""
    awake = ctypes.c_ulonglong()
    kernel32.QueryUnbiasedInterruptTime(ctypes.byref(awake))
    return kernel32.GetTickCount64() / 1000 - awake.value / 1e7


def night():
    """Созвон, ожидание и расшифровка, а компьютер спит, пока его не разбудят. Созвон после сна продолжается."""
    busy, still = app("night-busy"), app("night-still")
    check_processing.SOUND = check_processing.tracks()
    works = check_processing.prepare("night-work")
    check_processing.meeting(works.home, "2026.12.20-1000", times=8)
    writes, waits = Reco("night", [busy], tail_seconds=8), Reco("night-idle", [still])
    works.start()
    works.wait("worker.started", 20)
    fake, before = call(busy, 6 * 3600, "--reopen"), counted()
    writes.wait("call.started")
    time.sleep(10)
    power.nap()
    gone, last = 0.0, time.perf_counter()
    while gone < 5:
        time.sleep(0.2)
        now = time.perf_counter()
        gone, last = now - last, now
    woke = time.time()
    late = caught(waits, still)
    time.sleep(12)
    subprocess.run(["taskkill", "/T", "/F", "/PID", str(fake.pid)], capture_output=True, check=True)
    parts = 2 if gone > 120 else 1
    writes.wait("call.ended", 20, count=parts)
    works.wait("process.done", 200)
    text_ms = rules.moment(works.events("process.done")[0]) - woke
    for reco in writes, waits, works:
        reco.quit()
    after = [rules.moment(e) - woke for e in writes.events("call.started")[1:]]
    words = len(json.loads((works.home / "meetings/2026.12.20-1000/transcript.json").read_text("utf-8"))["segments"])
    text = (f"программы сеанса стояли {gone:.0f} с, по счётчику Windows сна {counted() - before:.0f} с, программа открывала звук {opened(busy)} раз, "
            f"записи {records(writes)}, продолжение пишется через {[round(a, 1) for a in after]} с после пробуждения, новый созвон пойман за {late:.1f} с, "
            f"расшифровка закончена через {text_ms:.0f} с, реплик {words}; журнал: {troubles(writes)}, без созвона: {troubles(waits)}, расшифровка: {troubles(works)}")
    assert len(records(writes)) == parts and late < 3 and len(records(waits)) == 1, text
    assert parts == 1 or records(writes)[0][1] == "computer-slept" and after[0] < 5, text
    assert waits.events("system.slept"), f"в журнале нет отметки о сне: {text}"
    assert len(works.events("worker.started")) == 1 and not works.events("process.failed"), f"сон принят за зависшую расшифровку: {text}"
    return text


NOTE = power.DIR / "reboot.json"


def reboot():
    """Перезагрузка посреди созвона, как из меню «Пуск». Итог проверяет `после`. `/g` просит Windows потом снова открыть
    заблокированный сеанс, если это в ней включено."""
    exe = app("reboot")
    reco = Reco("reboot", [exe])
    call(exe, 120)
    reco.wait("call.started")
    time.sleep(20)
    power.DIR.mkdir(parents=True, exist_ok=True)
    NOTE.write_text(json.dumps({"home": str(reco.home), "at": time.time()}), "utf-8")
    done = subprocess.run(["shutdown", "/g", "/t", "0"], capture_output=True)
    time.sleep(90)
    raise AssertionError(f"компьютер не перезагрузился: {done.returncode} {done.stderr.decode('cp866', 'replace').strip()}")


def after():
    """Запись, которую застала перезагрузка, цела, а Reco после неё работает."""
    note = json.loads(NOTE.read_text("utf-8"))
    home, exe = pathlib.Path(note["home"]), app("reboot")
    reco = Reco("after", [exe], start=False)
    reco.home = home
    before = records(reco)
    stopped = [e["d"]["reason"] for e in reco.events("app.stopped")]
    settings = reco.settings()
    reco.save({**settings, "apps": [exe.name]})
    reco.start()
    time.sleep(3)
    late = caught(reco, exe)
    reco.quit()
    NOTE.unlink()
    found = records(reco)
    text = f"остановка {stopped}, сразу после перезагрузки записи {before}, потом {found}, новый созвон пойман за {late:.1f} с, журнал: {troubles(reco)}"
    assert len(found) == 2 and 15 <= found[0][0] <= 26, text
    return text


if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    stages = {"звук": audio, "часы": clock, "сон": night, "перезагрузка": reboot, "после": after}
    if not (chosen := [a for a in sys.argv[1:] if a in stages]):
        chosen = ["звук", "часы"]
    run(*({name: stages[name]} for name in chosen), common=True)
