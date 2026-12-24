"""Проверка установщика и автообновления на этом ПК, около минуты.

    python tools/build.py && python tools/build.py window && python tools/check_install.py [СЦЕНАРИЙ…]
    python tools/check_install.py --shots ПАПКА [СЦЕНАРИЙ…]     заодно снимает окно в каждом состоянии обновления

Собирает установщики нескольких версий со своей папкой, своим именем и своим номером программы:
настоящий Reco, его автозапуск и запись в списке приложений не затрагиваются. Версии отличаются
только номером в свойствах `reco.exe`, сломанная — ещё и первыми командами. Обновления берутся из
папки, сеть не нужна. Микрофон не открывается, ненадолго показывается окно Reco.
Сценарий «зависшая версия» идёт полторы минуты и запускается только по имени.
"""
import atexit
import hashlib
import json
import os
import pathlib
import shutil
import struct
import subprocess
import sys
import time
import uuid
import winreg
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta

import analyze
import check_ui
import release
from check_capture import WORK, app, call, run
from check_tray import Reco

RUN = r"Software\Microsoft\Windows\CurrentVersion\Run"
APPS = r"Software\Microsoft\Windows\CurrentVersion\Uninstall"
SILENT = ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"]
FIRST, NEXT, BAD = "0.1.0", "0.2.0", "0.3.0"
RECORDING = 7  # код выхода установщика, когда Reco пишет созвон
PAYLOAD = WORK / "payload"
SHOTS = None
# первые команды сломанной программы: выйти с ошибкой или замереть
FALLS, HANGS = bytes.fromhex("B801000000C3"), bytes.fromhex("EBFE")


def value(key, name):
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, key) as opened:
            return winreg.QueryValueEx(opened, name)[0]
    except FileNotFoundError:
        return None


def remake(exe, version, start=None):
    """Меняет номер версии в свойствах программы, а если надо — и её первые команды."""
    data = bytearray(exe.read_bytes())
    at = data.index(struct.pack("<I", 0xFEEF04BD))
    major, minor, patch = map(int, version.split("."))
    struct.pack_into("<4I", data, at + 8, major << 16 | minor, patch << 16, major << 16 | minor, patch << 16)
    if start:
        head = struct.unpack_from("<I", data, 0x3C)[0]
        entry = struct.unpack_from("<I", data, head + 24 + 16)[0]
        count, optional = struct.unpack_from("<H", data, head + 6)[0], struct.unpack_from("<H", data, head + 20)[0]
        for n in range(count):
            size, address, _, offset = struct.unpack_from("<4I", data, head + 24 + optional + 40 * n + 8)
            if address <= entry < address + size:
                at = entry - address + offset
                data[at:at + len(start)] = start
    exe.write_bytes(data)


def files(root):
    return {str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest() for p in root.rglob("*")
            if p.is_file() and not p.name.startswith("unins")}


class Place(Reco):
    """Своя папка, свои установщики и канал обновлений к ним."""

    def __init__(self, name, versions, *extra, **settings):
        super().__init__(name, *extra, start=False, **settings)
        self.guid, self.bin = str(uuid.uuid4()).upper(), self.home / "bin"
        self.exe, self.channel = str(self.bin / "reco.exe"), WORK / f"{name}-channel"
        self.channel.mkdir()
        self.env = {"RECO_UPDATES": str(self.channel), "RECO_QUIET": "1"}
        self.key = rf"{APPS}\{{{self.guid}}}_is1"
        with ThreadPoolExecutor(3) as pool:
            list(pool.map(lambda v: self.package(*v), versions.items()))
        atexit.register(self.clean)

    def package(self, version, start):
        payload = WORK / f"{self.home.name}-{version}"
        shutil.copytree(PAYLOAD, payload)
        remake(payload / "reco.exe", version, start)
        if version != FIRST:
            # в новой версии нет одного файла прежней, зато есть свой
            (payload / f"only-{version}.txt").write_text(version)
        else:
            (payload / "old").mkdir()
            (payload / "old/gone.txt").write_text(version)
        release.listing(payload)
        release.package(payload, version, "проверка", self.channel, f"/DHome={self.home}", f"/DAppGuid={self.guid}", "/DFast")

    def publish(self, version):
        setup = self.channel / f"Reco-{version}-setup.exe"
        (self.channel / "latest.json").write_text(release.channel(setup, version))

    def setup(self, version, expect=0):
        done = subprocess.run([self.channel / f"Reco-{version}-setup.exe", *SILENT, f"/LOG={WORK / self.home.name}-{version}.log"],
                              env={**os.environ, **self.env}, timeout=60).returncode
        assert done == expect, f"установщик {version}: код {done} вместо {expect}"

    def uninstall(self, expect=0):
        done = subprocess.run([self.bin / "unins000.exe", *SILENT[:3]], timeout=60).returncode
        assert done == expect, f"удаление: код {done} вместо {expect}"

    def left(self, seconds=8):
        """Что осталось в Windows после удаления. Последние шаги идут уже после выхода unins000.exe."""
        end = time.monotonic() + seconds
        while True:
            found = {"список приложений": self.installed(), "автозапуск": self.autostart(), "ярлык": self.shortcut().exists(),
                     "программа": self.bin.exists(), "обновления": (self.home / "updates").exists()}
            found = [name for name, there in found.items() if there]
            if not found or time.monotonic() > end:
                return found
            time.sleep(0.2)

    def installed(self):
        return value(self.key, "DisplayVersion")

    def autostart(self):
        return value(RUN, f"Reco {self.home}")

    def shortcut(self):
        return pathlib.Path(os.environ["APPDATA"], "Microsoft/Windows/Start Menu/Programs", f"Reco (проверка {self.guid[:8]}).lnk")

    def line(self, part, seconds=20):
        """Ждёт в меню строку с этими словами."""
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if part in self.menu():
                return
            time.sleep(0.3)
        raise AssertionError(f"в меню нет «{part}»: {self.menu()}")

    def running(self):
        """Номера процессов из папки программы."""
        script = f"Get-Process reco, reco-ui -ErrorAction SilentlyContinue | Where-Object Path -like '{self.home}\\*' | ForEach-Object {{ \"$($_.Id) $($_.Path)\" }}"
        out = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True).stdout
        return {int(line.split(" ", 1)[0]): line.split(" ", 1)[1] for line in out.splitlines() if line.strip()}

    def gone(self, name="", seconds=8):
        end = time.monotonic() + seconds
        while [path for path in self.running().values() if name in path]:
            assert time.monotonic() < end, f"не закрылось: {self.running()}"
            time.sleep(0.2)

    def look(self, *steps, first="--main"):
        """Окно установленной копии выполняет шаги."""
        return check_ui.rehearse(self, *steps, first=first, ui=str(self.bin / "ui/reco-ui.exe"))

    def one_window(self):
        """Окно открыто, и оно одно."""
        opened = [path for path in self.running().values() if "reco-ui" in path]
        assert len(opened) == 1, f"окон {len(opened)} вместо одного"

    def clean(self):
        """Что бы ни случилось, в Windows ничего не остаётся."""
        for pid in self.running():
            subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)
        if (self.bin / "unins000.exe").exists():
            subprocess.run([self.bin / "unins000.exe", *SILENT[:3]], timeout=60)


def life():
    """Установка, занятость записью, обновление, сломанная версия, удаление — одна жизнь одной папки."""
    exe = app("install")
    place = Place("install", {FIRST: None, NEXT: None, BAD: FALLS}, [exe])
    told = []

    place.setup(FIRST)
    assert place.installed() == FIRST and not place.running()
    assert place.autostart() == f'"{place.exe}" --home "{place.home}"', place.autostart()
    assert place.shortcut().exists(), "нет ярлыка"
    assert (place.bin / "old/gone.txt").exists() and (place.bin / "ui/reco-ui.exe").exists()
    told.append("ставится сам, автозапуск и ярлык есть")

    place.publish(NEXT)
    place.start()
    place.wait("update.downloaded")
    place.line(f"Обновить до {NEXT}")
    place.send("Запускать вместе с Windows")
    assert place.autostart() is None
    fake = call(exe, 9)
    place.wait("call.started")
    place.setup(NEXT, expect=RECORDING)
    place.uninstall(expect=1)
    place.send(f"Обновить до {NEXT}")
    place.line("встанет после записи")
    assert place.installed() == FIRST and place.process.poll() is None
    fake.wait()
    place.wait("call.ended")
    told.append("во время записи ни установка, ни удаление не начинаются")

    subprocess.run([place.exe, "--home", str(place.home), "--main"], timeout=20)
    place.one_window()
    landed = place.wait("update.landed", 45)
    assert landed["version"] == NEXT and place.installed() == NEXT and place.autostart() is None, landed
    place.wait("update.alive", 15)
    place.wait("guard.stopped", 5)
    assert not (place.bin / "old").exists() and (place.bin / f"only-{NEXT}.txt").exists(), "лишнее прежней версии осталось"
    place.one_window()
    assert len(place.saved()) == 1, "запись пропала"
    told.append("обновление само ждёт конца записи и возвращает окно")

    before = files(place.bin)
    place.setup(FIRST, expect=1)
    assert place.installed() == NEXT
    place.publish(BAD)
    place.send("Выйти")
    place.gone("bin\\reco.exe")
    state = place.home / "updates/state.json"
    known = json.loads(state.read_text("utf-8"))
    state.write_text(json.dumps({**known, "checked": known["checked"] - 2 * 86_400_000}), "utf-8")  # прошло два дня
    place.start()  # окно всё это время открыто
    place.wait("update.downloaded", count=2)
    place.message(0x8001, 0, 0x405)  # щелчок по уведомлению о новой версии
    started = time.monotonic()
    place.wait("update.returned", 45)
    took = time.monotonic() - started
    assert place.installed() == NEXT and files(place.bin) == before, "вернулась не та версия"
    place.line(f"Обновить до {BAD} ещё раз")
    place.one_window()
    close = "Get-Process reco-ui | Where-Object Path -like '%s\\*' | ForEach-Object { [void]$_.CloseMainWindow() }"
    subprocess.run(["powershell", "-NoProfile", "-Command", close % place.home], check=True)
    place.gone("reco-ui")
    place.look({"size": [1240, 860]}, {"until": "Повторить", **shot("a7-не-вышло")}, {"open": "--settings updates", "until": "не запустилась", **shot("s6-не-вышло")})
    told.append(f"сломанная версия заменена прежней за {took:.0f} с")

    place.send("Запускать вместе с Windows")
    assert place.autostart()
    place.uninstall()
    place.gone()
    left = place.left()
    assert not left, f"после удаления осталось: {left}"
    assert len(place.saved()) == 1 and place.settings()["apps"] == [exe.name]
    told.append("после удаления остались встречи и настройки")

    since = datetime.now().astimezone() - timedelta(minutes=10)
    found = [f"{kind} {text}" for kind, _, text, _ in analyze.analyze(place.home, since, tests=True)[2]
             if not text.startswith("Windows промолчала")]
    assert len(found) == 2 and "возвращена" in found[0] and "Reco обновлён" in found[1], found
    told.append("разбор журнала называет откат и обновление")
    return "; ".join(told)


def shot(name):
    return {"wait": 500, "shot": str(SHOTS / f"{name}.png")} if SHOTS else {}


def button():
    """Кнопка в окне, раздел настроек и строка в панели на настоящей установленной копии."""
    exe = app("button")
    place = Place("button", {FIRST: None, NEXT: None}, [exe], update_auto=False)
    place.setup(FIRST)
    place.publish(FIRST)
    place.start()
    place.wait("update.checked")
    big, thin = {"size": [1240, 860]}, {"size": [560, 760]}
    seen = place.look(big, {"until": "Записей пока нет"}, {"open": "--settings updates", "until": "Новых версий нет", "read": True, **shot("s1-нет")})
    assert f"Reco {FIRST}" in seen[0]["text"], seen
    # канал замолчал, а потом назвал новую версию
    (place.channel / "latest.json").write_text("не то")
    place.look(big, {"until": "Новых версий нет"}, {"press": "Проверить сейчас", "until": "не ответил", **shot("s2-нет-связи")}, first="--settings updates")
    place.publish(NEXT)
    place.look(big, {"press": "Проверить сейчас", "until": f"Есть версия {NEXT}, "}, {**shot("s3-предложено")}, {"press": "К записям", "wait": 300, **shot("a1-предложено")},
               {"open": "--settings updates", "until": f"Есть версия {NEXT}, "}, {"press": "Скачивать обновления сами", "until": "уже скачана", **shot("s4-скачано")},
               {"press": "К записям", "wait": 300, **shot("a2-скачано")}, {"theme": "dark", **shot("a3-тёмная")}, {"theme": "light", "size": [1000, 700], **shot("a4-среднее")},
               {**thin, **shot("a5-узкое")}, first="--settings updates")
    fake = call(exe, 12)
    place.wait("call.started")
    place.look(big, {"until": "Пишется"}, {"press": "Обновить", "until": "После записи", **shot("a6-ждёт")},
               {"open": "--settings updates", "until": "поставится сама", **shot("s5-ждёт")})
    assert place.installed() == FIRST
    # панель спрятали, но её процесс ещё живёт и держит файлы: он закроется сам, а окно после установки не откроется
    script = place.home / "панель.json"
    check_ui.write(script, [{"until": f"Есть версия {NEXT}", **shot("p1-ждёт")}, {"open": "--panel 1500,1000"}, {"wait": 60_000}])
    subprocess.Popen([place.bin / "ui/reco-ui.exe", "--panel", "1500,1000", "--home", str(place.home), "--script", str(script)])
    fake.wait()
    place.wait("update.landed", 45)
    place.wait("update.alive", 15)
    assert place.installed() == NEXT and not [p for p in place.running().values() if "reco-ui" in p], place.running()
    assert len(place.events("window.closed")) == 5, "панель не закрылась сама, её оборвал установщик"
    place.look({"until": "Последние встречи", "read": True}, first="--panel 1500,1000")
    check_ui.healthy(place)
    place.uninstall()
    return "проверка сейчас, предложение, скачивание и ожидание видны в окне, нажатие ставит версию, после панели окно не открывается"


def frozen():
    """Новая версия запустилась и молчит: страж закрывает её сам."""
    place = Place("frozen", {FIRST: None, BAD: HANGS})
    place.setup(FIRST)
    before = files(place.bin)
    place.publish(BAD)
    place.start()
    place.wait("update.downloaded")
    place.send(f"Обновить до {BAD}")
    place.wait("update.returned", 130)
    assert place.installed() == FIRST and files(place.bin) == before
    place.uninstall()
    return "зависшая версия закрыта, прежняя работает"


if __name__ == "__main__":
    release.assemble(PAYLOAD)
    if "--shots" in sys.argv:
        at = sys.argv.index("--shots")
        SHOTS = pathlib.Path(sys.argv[at + 1]).absolute()
        SHOTS.mkdir(parents=True, exist_ok=True)
        del sys.argv[at:at + 2]
    everything = {"установка и обновления": life, "кнопка в окне": button, "зависшая версия": frozen}
    names = sys.argv[1:] or ["установка и обновления", "кнопка в окне"]
    run({name: everything[name] for name in names})
