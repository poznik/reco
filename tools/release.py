"""Выпуск Reco для Windows: программы, их проверка и установщик.

    python tools/release.py            выпуск из закоммиченного кода, dist/windows/<версия>
    python tools/release.py --draft    то же из правок на диске, target/draft; никому не отдавать

Версия — в Cargo.toml, `[workspace.package]`. Одна версия — один код: уже выпущенную из другого
кода скрипт не выпускает. Нужен Inno Setup 6: `winget install JRSoftware.InnoSetup`.
"""
import hashlib
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor

import build

ROOT = build.ROOT
BIN = ROOT / "target/release"
# этих библиотек в чистой Windows нет: их ставит пакет Visual C++
REDISTRIBUTABLE = re.compile(r"^(vcruntime|msvcp|concrt|vccorlib|vcomp|mfc|ucrtbased)", re.I)
sys.stdout.reconfigure(encoding="utf-8")
LEGAL = "LICENSE", "THIRD-PARTY-NOTICES.txt"
CODE = ["--", "Cargo.toml", "Cargo.lock", *LEGAL, "crates", "ui", "installer", ":(exclude)*.md"]


def git(*args):
    return subprocess.run(["git", *args], cwd=ROOT, capture_output=True, text=True, encoding="utf-8")


def compiler():
    places = [os.environ.get("LOCALAPPDATA", "") + "/Programs", os.environ.get("ProgramFiles(x86)", ""), os.environ.get("ProgramFiles", "")]
    found = [p for p in (pathlib.Path(place) / "Inno Setup 6/ISCC.exe" for place in places) if p.is_file()]
    if not found:
        sys.exit("Нет Inno Setup 6. Поставь его: winget install JRSoftware.InnoSetup")
    return found[0]


def listing(payload):
    """Список файлов версии: по нему следующая убирает лишнее."""
    names = sorted(str(p.relative_to(payload)) for p in payload.rglob("*") if p.is_file() and p.name != "reco.files")
    foreign = [n for n in names if not n.isascii()]
    assert not foreign, f"имена не латиницей, установщик их не прочтёт: {foreign}"
    (payload / "reco.files").write_text("\n".join([*names, "reco.files"]) + "\n", "ascii")


def assemble(payload):
    shutil.rmtree(payload, ignore_errors=True)
    shutil.copytree(BIN / "ui", payload / "ui")
    for name in "reco.exe", "reco-worker.exe":
        shutil.copy2(BIN / name, payload)
    for name in LEGAL:
        shutil.copy2(ROOT / name, payload)
    listing(payload)


def libraries(payload):
    """Каждая программа находит свои библиотеки рядом с собой или в чистой Windows."""
    studio = build.visual_studio()
    tools = sorted(studio.glob("VC/Tools/MSVC/*/bin/Hostx64/x64/dumpbin.exe")) if studio else []
    assert tools, "нет dumpbin из Visual Studio"
    system = pathlib.Path(os.environ["SystemRoot"]) / "System32"
    files = [p for p in payload.rglob("*") if p.suffix.lower() in (".exe", ".dll")]

    def one(path):
        text = subprocess.run([tools[-1], "/nologo", "/dependents", path], capture_output=True, text=True, errors="replace").stdout
        names = re.findall(r"^\s+(\S+\.dll)\s*$", text, re.M | re.I)
        fits = lambda n: (path.parent / n).exists() or re.match(r"(api|ext)-ms-win-", n, re.I) or (  # noqa: E731
            not REDISTRIBUTABLE.match(n) and (system / n).exists())
        return [f"{path.relative_to(payload)}: {n}" for n in names if not fits(n)]
    with ThreadPoolExecutor(8) as pool:
        lacking = [line for lines in pool.map(one, files) for line in lines]
    assert not lacking, "нет в чистой Windows: " + ", ".join(lacking)
    return len(files)


def personal(payload):
    """Имени пользователя и путей этого ПК в файлах быть не должно."""
    name = pathlib.Path.home().name
    marks = [m.lower() for word in (f"\\{name}\\", f"/{name}/") for m in (word.encode(), word.encode("utf-16-le"))]
    found = [str(p.relative_to(payload)) for p in payload.rglob("*") if p.is_file() and any(m in p.read_bytes().lower() for m in marks)]
    assert not found, f"внутри есть пути этого ПК: {found}"


def starts(payload, version, commit):
    """Программа запускается из этой папки и называет свою версию и коммит."""
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as home:
        done = subprocess.run([payload / "reco.exe", "--home", home, "--seconds", "2"], timeout=30, env={**os.environ, "RECO_QUIET": "1"})
        log = "".join(p.read_text("utf-8") for p in pathlib.Path(home, "logs").glob("*.jsonl"))
    assert done.returncode == 0, f"reco.exe вышел с кодом {done.returncode}"
    assert f'"version":"{version}"' in log and f'"build":"{commit}"' in log, "reco.exe собран из другого кода"


def package(payload, version, commit, out, *more):
    """Собирает установщик и возвращает путь к нему."""
    args = [compiler(), "/Qp", f"/DAppVersion={version}", f"/DAppCommit={commit}", f"/DPayload={payload}", f"/DOutput={out}", *more]
    done = subprocess.run([*args, ROOT / "installer/reco.iss"], capture_output=True, text=True, encoding="utf-8", errors="replace")
    assert done.returncode == 0, f"Inno Setup: {done.stdout}{done.stderr}"
    return pathlib.Path(out) / f"Reco-{version}-setup.exe"


def channel(setup, version):
    """Что канал говорит о версии: `latest.json`."""
    entry = {"version": version, "sha256": hashlib.sha256(setup.read_bytes()).hexdigest(), "size": setup.stat().st_size}
    return json.dumps({"windows": entry}, indent=2) + "\n"


def main():
    draft = sys.argv[1:] == ["--draft"]
    if sys.argv[1:] and not draft:
        sys.exit(__doc__)
    version = build.version()
    out = ROOT / "target/draft" if draft else ROOT / "dist/windows" / version
    commit = git("describe", "--always", "--dirty=+").stdout.strip()
    if not draft:
        if git("status", "--porcelain", *CODE).stdout.strip():
            sys.exit("Есть незакоммиченные правки кода. Закоммить их или собери черновик: --draft")
        stamp = out / "commit"
        if stamp.exists() and git("diff", "--quiet", stamp.read_text().strip(), "HEAD", *CODE).returncode:
            sys.exit(f"Версия {version} уже выпущена из другого кода. Подними её в Cargo.toml, закоммить и повтори")
    print(f"Reco {version}, {commit}", flush=True)
    env = build.environment()
    subprocess.run(["cargo", "build", "--release", "-p", "reco", "-p", "reco-worker"], cwd=ROOT, env=env, check=True)
    build.window()
    payload = ROOT / "target/payload"
    assemble(payload)
    starts(payload, version, commit)
    personal(payload)
    count = libraries(payload)
    print(f"Файлы проверены: {count} программ и библиотек, чужих путей нет", flush=True)
    out.mkdir(parents=True, exist_ok=True)
    setup = package(payload, version, commit, out)
    latest = channel(setup, version)
    digest = json.loads(latest)["windows"]["sha256"]
    (out / "latest.json").write_text(latest, "ascii", newline="\n")
    setup.with_name(setup.name + ".sha256").write_text(f"{digest} *{setup.name}\n", "ascii", newline="\n")
    # «+» бывает и от правок вне кода, а сам код сверен выше
    (out / "commit").write_text(commit.rstrip("+") + "\n", "ascii", newline="\n")
    print(f"{setup}\n{setup.stat().st_size / 1e6:.1f} МБ, SHA-256 {digest}")


if __name__ == "__main__":
    try:
        main()
    except (AssertionError, subprocess.CalledProcessError) as e:
        sys.exit(f"Выпуск не собран: {e}")
