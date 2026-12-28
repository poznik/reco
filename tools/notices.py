"""Собирает THIRD-PARTY-NOTICES.txt: лицензии всего, что попадает в установщик.

    python tools/notices.py

Запускай после перемены зависимостей в Cargo.toml или Reco.App.csproj. Тексты берутся из скачанных
пакетов, поэтому сначала собери программу: `python tools/build.py` и `python tools/build.py window`.
"""
import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
NUGET = pathlib.Path.home() / ".nuget/packages"
OUT = ROOT / "THIRD-PARTY-NOTICES.txt"
LINE = "\n\n" + "-" * 72 + "\n\n"
HEAD = """Third-party software distributed with Reco

Reco's MIT license covers its own source code. Third-party components retain their
respective notices and licenses, reproduced below. Speech models are not part of the
distribution: Reco downloads them from Hugging Face, each under its own license."""


def text(path):
    raw = path.read_bytes()
    for encoding in ("utf-8-sig", "cp1252"):
        try:
            return "\n".join(line.rstrip() for line in raw.decode(encoding).splitlines()).strip()
        except UnicodeDecodeError:
            continue


def crates():
    """Пакеты Rust, которые попадают в программы. Один и тот же текст печатается один раз."""
    meta = json.loads(subprocess.run(["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"],
                                     cwd=ROOT, capture_output=True, check=True).stdout)
    groups = {}
    for package in sorted((p for p in meta["packages"] if p["source"] or p["name"] == "transcribe-cpp-sys"), key=lambda p: p["name"]):
        folder = pathlib.Path(package["manifest_path"]).parent
        files = [p for p in sorted(folder.iterdir()) if p.is_file() and re.match(r"licen[sc]e|copying|notice|third-party-lic", p.name, re.I)]
        # из двух лицензий на выбор берётся MIT, особые условия вроде Unicode остаются
        if any("mit" in p.name.lower() for p in files):
            files = [p for p in files if not re.search(r"apache|copying", p.name, re.I) and p.name != "LICENSE"]
        assert files, f"нет текста лицензии: {package['name']}"
        name = f"{package['name']} {package['version']} ({package['license']})"
        groups.setdefault("\n\n".join(text(p) for p in files), []).append(name)
    return ["\n".join(names) + "\n\n" + body for body, names in groups.items()]


def packages():
    """Пакеты .NET: окно, его библиотеки и среда, вшитая в reco-ui.exe."""
    project = json.loads((ROOT / "target/ui/obj/Reco.App/project.assets.json").read_text("utf-8"))
    wanted = [name.split("/") for name, lib in project["libraries"].items()
              if lib["type"] == "package" and "buildtools" not in name.lower()]
    sdk = sorted((NUGET / "runtime.win-x64.microsoft.dotnet.ilcompiler").iterdir(), key=lambda p: [int(n) for n in p.name.split(".")])[-1]
    groups = {}
    for name, version in [*wanted, [sdk.parent.name, sdk.name]]:
        files = [p for p in sorted((NUGET / name.lower() / version).iterdir()) if re.match(r"licen[sc]e|notice|third-party", p.name, re.I)]
        if files:
            groups.setdefault("\n\n".join(text(p) for p in files), []).append(f"{name} {version}")
    dotnet = "The MIT License (MIT)\n\nCopyright (c) .NET Foundation and Contributors\n\nAll rights reserved."
    return [f".NET runtime {sdk.name} (MIT)\n\n{dotnet}", *("\n".join(names) + "\n\n" + body for body, names in groups.items())]


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8")
    parts = [HEAD, *crates(), *packages()]
    OUT.write_text(LINE.join(parts) + "\n", "utf-8", newline="\n")
    print(f"{OUT.name}: {len(parts) - 1} разделов, {OUT.stat().st_size / 1000:.0f} КБ")
