"""Окно Reco под настоящими мышью и клавиатурой. Нужен открытый сеанс, курсор и передний план заняты около минуты.

    python tools/build.py && python tools/build.py window && python tools/check_hands.py [СЦЕНАРИЙ …]

Нажатие уходит, только если под курсором окно этой проверки, а клавиша — только если оно впереди: чужие программы
не заденет. Где что стоит, говорит UI Automation, та же, что у экранных дикторов, поэтому имена кнопок проверяются заодно.
"""
import atexit
import ctypes
import json
import subprocess
import threading
import time
from ctypes import wintypes

import check_ui
from check_capture import WORK, app, call, run
from check_processing import Calendar
from check_ui import bin_items, healthy, home, wincal

user32 = ctypes.WinDLL("user32", use_last_error=True)
user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))  # иначе точки на экране с масштабом не сойдутся
user32.WindowFromPoint.argtypes, user32.WindowFromPoint.restype = [wintypes.POINT], wintypes.HWND
user32.GetForegroundWindow.restype = wintypes.HWND
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]

EYES = r"""
[Console]::OutputEncoding = [Console]::InputEncoding = [Text.Encoding]::UTF8
Add-Type -Name D -Namespace W -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetProcessDpiAwarenessContext(IntPtr v);'
[void][W.D]::SetProcessDpiAwarenessContext([IntPtr]-4)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$A = [Windows.Automation.AutomationElement]; $T = [Windows.Automation.TreeScope]
while ($null -ne ($line = [Console]::In.ReadLine())) {
  $q = $line | ConvertFrom-Json
  $found = @()
  try {
    $own = New-Object Windows.Automation.PropertyCondition($A::ProcessIdProperty, [int]$q.pid)
    foreach ($w in $A::RootElement.FindAll($T::Children, $own)) {
      foreach ($e in $w.FindAll($T::Subtree, [Windows.Automation.Condition]::TrueCondition)) {
        $c = $e.Current
        if ($c.Name -and ($q.name -eq '' -or $c.Name -eq $q.name -or ($q.part -and $c.Name.Contains($q.name)))) {
          $r = $c.BoundingRectangle
          if (-not $r.IsEmpty -and -not $c.IsOffscreen) {
            $found += ,@{ name = $c.Name; kind = $c.ControlType.ProgrammaticName.Substring(12); x = [int]$r.X; y = [int]$r.Y; w = [int]$r.Width; h = [int]$r.Height; focus = $c.HasKeyboardFocus }
          }
        }
      }
    }
  } catch { }
  [Console]::Out.WriteLine((ConvertTo-Json -Compress -Depth 3 @{ found = $found }))
}
"""


user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_uint]


def windows(pid):
    """Видимые окна процесса."""
    found = []

    @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    def one(window, _):
        own = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(own))
        if own.value == pid and user32.IsWindowVisible(window):
            found.append(window)
        return True

    user32.EnumWindows(one, 0)
    return found


class Eyes:
    """Что видно в окнах процесса. Один PowerShell на всю проверку: запуск каждого стоит полсекунды."""

    def __init__(self):
        script = WORK / "eyes.ps1"
        script.write_text(EYES, "utf-8-sig")
        self.process = subprocess.Popen(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(script)],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")
        atexit.register(self.process.kill)

    def look(self, pid, name="", part=False):
        self.process.stdin.write(json.dumps({"pid": pid, "name": name, "part": part}) + "\n")
        self.process.stdin.flush()
        return json.loads(self.process.stdout.readline())["found"]


class Hands:
    """Окно, открытое как у человека, и руки над ним."""

    def __init__(self, reco, first="--main"):
        self.reco, self.eyes = reco, Eyes()
        self.ui = subprocess.Popen([check_ui.UI, *first.split(" "), "--home", str(reco.home)])
        atexit.register(self.ui.kill)
        self.pid = self.ui.pid
        self.find("")
        # запущенному не щелчком окну Windows не даёт встать вперёд, а щелчок поднимет его и сам
        for window in windows(self.pid):
            user32.SetWindowPos(window, -1, 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)

    def find(self, name, part=False, seconds=8, kinds=(), at=0):
        end = time.monotonic() + seconds
        while True:
            fit = [e for e in self.eyes.look(self.pid, name, part) if not kinds or e["kind"] in kinds]
            if fit:
                return fit[at]
            assert self.ui.poll() is None, f"окно закрылось с кодом {self.ui.returncode}"
            if time.monotonic() > end:
                names = sorted({e["name"][:40] for e in self.eyes.look(self.pid)})
                raise AssertionError(f"на экране нет «{name}», есть: {names[:60]}")
            time.sleep(0.05)

    def gone(self, name, part=False, seconds=8):
        end = time.monotonic() + seconds
        while self.eyes.look(self.pid, name, part):
            assert time.monotonic() < end, f"«{name}» всё ещё на экране"
            time.sleep(0.05)

    def owner(self, window):
        pid = wintypes.DWORD()
        user32.GetWindowThreadProcessId(window, ctypes.byref(pid))
        return pid.value

    def point(self, x, y):
        user32.SetCursorPos(int(x), int(y))
        time.sleep(0.03)
        window = user32.WindowFromPoint(wintypes.POINT(int(x), int(y)))
        assert self.owner(window) == self.pid, f"в точке {int(x)},{int(y)} чужое окно процесса {self.owner(window)}, не нажимаю"

    def click(self, name, times=1, right=False, gap=0.06, **where):
        e = self.find(name, **where) if isinstance(name, str) else name
        x, y = e["x"] + e["w"] / 2, e["y"] + e["h"] / 2
        self.point(x, y)
        down, up = (8, 16) if right else (2, 4)
        for n in range(times):
            if n:
                time.sleep(gap)
                self.point(x, y)
            user32.mouse_event(down, 0, 0, 0, 0)
            user32.mouse_event(up, 0, 0, 0, 0)
        return e

    def key(self, *codes, times=1):
        for _ in range(times):
            assert self.owner(user32.GetForegroundWindow()) == self.pid, "впереди чужое окно, клавиш не жму"
            for c in codes:
                user32.keybd_event(c, 0, 0, 0)
            for c in reversed(codes):
                user32.keybd_event(c, 0, 2, 0)
            time.sleep(0.04)

    def focused(self):
        return next((e["name"] for e in reversed(self.eyes.look(self.pid)) if e["focus"]), None)

    def close(self):
        subprocess.run(["taskkill", "/PID", str(self.pid)], capture_output=True)  # без /F: окно закрывается само, как по крестику
        code = self.ui.wait(15)
        self.eyes.process.kill()
        assert code == 0, f"окно закрылось с кодом {code}"
        healthy(self.reco)


TAB, ENTER, ESC, SHIFT, SPACE = 0x09, 0x0D, 0x1B, 0x10, 0x20


def asked(reco, what):
    return [e["d"] for e in reco.events("window.asked") if e["d"]["do"] == what]


def double_stop():
    """Двойной щелчок по «Стоп», быстрый и медленный: запись остановлена один раз, на месте кнопки не нажато другое."""
    exe = app("twice")
    reco = home("twice", apps=[exe.name])
    said = []
    for first, gap in (("", 0.06), ("", 0.3), ("--panel 900,700", 0.06), ("--panel 900,700", 0.3)):
        fake = call(exe, 25)
        folder = reco.wait("call.started", count=len(said) + 1)["folder"]
        hands = Hands(reco, first or f"--meeting {folder}")
        stop = hands.find("Стоп", kinds=("Button",))
        time.sleep(1)  # окно ещё едет на место
        stop = hands.find("Стоп", kinds=("Button",))
        before = len(reco.events("window.asked"))
        hands.click(stop, times=2, gap=gap)
        reco.wait("call.ended", count=len(said) + 1)
        time.sleep(1)
        did = [e["d"]["do"] for e in reco.events("window.asked")[before:] if e["d"]["do"] not in ("settings", "events", "people", "state")]
        said.append((f"{'панель' if first else 'окно'}, {gap} с", did))
        assert (reco.home / "meetings" / folder / "meta.json").exists(), f"{first}: запись не сохранена, просьбы {did}"
        hands.ui.kill() if first else hands.close()
        fake.kill()
        time.sleep(3)
    reco.quit()
    # просьба названа номером созвона, поэтому вторая такая же ничего не меняет
    assert all(set(did) == {"stop"} for _, did in said) and len(reco.events("call.ended")) == len(said), said
    return f"просьбы: {said}"


def double_delete():
    """Двойной щелчок по «Удалить в корзину»: удалена одна встреча, «Вернуть» её возвращает."""
    reco = home("delete")
    hands = Hands(reco, f"--meeting {reco.names['m05']}")
    root = reco.home / "meetings"
    before = len(list(root.iterdir()))
    hands.click("Ещё", kinds=("Button", "SplitButton"))
    hands.click("Удалить в корзину", kinds=("MenuItem",), times=2)
    hands.find("Встреча в корзине Windows", part=True)
    hands.click("Вернуть", kinds=("Button",), times=2)
    time.sleep(1)
    assert len(list(root.iterdir())) == before and not asked(reco, "trash"), asked(reco, "trash")
    hands.click("Ещё", kinds=("Button", "SplitButton"))
    hands.click("Удалить в корзину", kinds=("MenuItem",), times=2)
    hands.close()  # окно закрыли раньше, чем исчезло сообщение
    reco.wait("window.closed")
    time.sleep(1)
    after, sent = len(list(root.iterdir())), asked(reco, "trash")
    reco.quit()
    binned = bin_items(reco.home, delete=True)
    assert before - after == 1 == len(binned) == len(sent), f"было {before}, стало {after}, в корзине {binned}, просьб {len(sent)}"
    return "удалена одна, «Вернуть» работает, закрытое окно удаление не теряет"


def keyboard():
    """Tab обходит всё окно и не застревает, Enter открывает, Esc закрывает меню и правку, правая кнопка открывает меню реплики."""
    reco = home("keys")
    hands = Hands(reco, f"--meeting {reco.names['m05']}")
    hands.find("Изменить тему")
    time.sleep(1)
    talk = json.loads((reco.home / "meetings" / reco.names["m05"] / "transcript.json").read_text("utf-8"))["segments"]
    line = next(e for s in talk[1:] for e in hands.eyes.look(hands.pid, s["text"][:30], True) if e["kind"] == "Text")
    hands.click(line, right=True)
    hands.find("Слушать отсюда", part=True, kinds=("MenuItem",))
    hands.key(ESC)
    hands.gone("Слушать отсюда", part=True)
    seen = []
    for _ in range(120):
        hands.key(TAB)
        seen.append(hands.focused())
        if len(seen) > 5 and seen[-3:] == seen[:3]:
            break  # обошёл круг
    names = [s for s in dict.fromkeys(seen) if s]
    blank = seen.count(None)
    hands.click("Изменить тему", kinds=("Button",))
    hands.find("Enter — сохранить", part=True)
    hands.key(ord("Q"))
    hands.key(ESC)
    hands.gone("Enter — сохранить", part=True)
    assert not asked(reco, "title"), "Esc сохранил тему"
    hands.close()
    reco.quit()
    text = f"Tab прошёл {len(names)} мест за {len(seen)} нажатий, без имени {blank}: {names[:8]}"
    assert len(names) >= 10 and len(seen) < 120, f"{text}, последние {seen[-6:]}"
    assert blank <= 1, f"{text}, {seen}"
    return text


if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    Calendar(wincal)
    run({"двойной стоп": double_stop}, {"двойное удаление": double_delete}, {"клавиатура": keyboard})
