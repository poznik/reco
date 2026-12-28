"""Сборка Reco: находит CMake и Ninja из Visual Studio и зовёт cargo.

    python tools/build.py [ПАРАМЕТРЫ CARGO]     без параметров — build --release
    python tools/build.py window                окно: target/release/ui, нужен .NET SDK 10

Нужна для первой сборки: движок расшифровки собирается из исходников C++, перед этим на них
накладывается заплатка `tools/engine/streaming.patch`. Дальше он уже готов, и обычный `cargo`
работает сам, пока не сменится версия движка, заплатка или настройки.
"""
import hashlib
import io
import os
import pathlib
import shutil
import subprocess
import sys
import tarfile
import tomllib
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Движок: пакет с crates.io и его контрольная сумма. Cargo.toml берёт его уже с заплаткой, из target/engine.
CRATE = "transcribe-cpp-sys-0.6.0"
CRATE_SHA = "7f20aca77f01e07a7080ee850286b03518e65514b7478348287d2c7a7c69473e"
PATCH = ROOT / "tools/engine/streaming.patch"
VSWHERE = pathlib.Path(os.environ.get("ProgramFiles(x86)", "")) / "Microsoft Visual Studio/Installer/vswhere.exe"


def version():
    """Одна на все программы, из Cargo.toml."""
    return tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]


def visual_studio():
    if not VSWHERE.exists():
        return None
    found = subprocess.run([VSWHERE, "-latest", "-products", "*", "-property", "installationPath"],
                           capture_output=True, text=True, check=True).stdout.strip()
    return pathlib.Path(found) if found else None


def crate():
    """Пакет движка: тот, что уже скачал cargo, а если его нет — с crates.io."""
    cargo = pathlib.Path(os.environ.get("CARGO_HOME", pathlib.Path.home() / ".cargo"))
    for path in cargo.glob(f"registry/cache/*/{CRATE}.crate"):
        if hashlib.sha256(data := path.read_bytes()).hexdigest() == CRATE_SHA:
            return data
    url = f"https://static.crates.io/crates/{CRATE.rsplit('-', 1)[0]}/{CRATE}.crate"
    with urllib.request.urlopen(url, timeout=120) as answer:
        data = answer.read()
    if hashlib.sha256(data).hexdigest() != CRATE_SHA:
        sys.exit(f"{CRATE}: контрольная сумма не сошлась")
    return data


def engine():
    """Исходники движка с заплаткой. Готовые не трогает: иначе он каждый раз собирался бы заново."""
    folder = ROOT / "target/engine" / CRATE
    stamp = folder / ".patched"
    want = hashlib.sha256(CRATE_SHA.encode() + PATCH.read_bytes()).hexdigest()
    if stamp.exists() and stamp.read_text() == want:
        return
    shutil.rmtree(folder, ignore_errors=True)
    with tarfile.open(fileobj=io.BytesIO(crate())) as archive:
        archive.extractall(folder.parent, filter="data")
    # папка лежит внутри репозитория Reco, а заплатка не про него
    env = {**os.environ, "GIT_CEILING_DIRECTORIES": str(folder.parent)}
    subprocess.run(["git", "-c", "core.autocrlf=false", "apply", "--whitespace=nowarn", str(PATCH)], cwd=folder, env=env, check=True)
    stamp.write_text(want)


def environment():
    engine()
    env = dict(os.environ)
    studio = visual_studio()
    tools = studio / "Common7/IDE/CommonExtensions/Microsoft/CMake" if studio else None
    if tools and tools.is_dir():
        env["PATH"] = os.pathsep.join([env["PATH"], str(tools / "CMake/bin"), str(tools / "Ninja")])
        env.setdefault("CMAKE_GENERATOR", "Ninja")
    # Сборка движка идёт через короткую ссылку в AppData\Local. Внутри приложения Claude эта папка
    # у каждого процесса своя, и Ninja не видит того, что записал CMake.
    short = ROOT / "target" / "short"
    short.mkdir(parents=True, exist_ok=True)
    env["LOCALAPPDATA"] = str(short)
    # Библиотеки Visual C++ — внутри программ: в чистой Windows их нет. Пути сборки в программах
    # обезличены: в них имя пользователя, а программы уходят другим людям.
    home = pathlib.Path.home()
    flags = ["-Ctarget-feature=+crt-static", f"--remap-path-prefix={home}=~", f"--remap-path-prefix={ROOT}=reco"]
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    env["CMAKE_TOOLCHAIN_FILE"] = str(ROOT / "tools" / "static.cmake")
    env["CL"] = f"/d1trimfile:{home}\\ " + env.get("CL", "")
    return env


def window():
    """Окно и его библиотека. Чужих файлов в папке не остаётся: она собирается заново."""
    env = environment()
    subprocess.run(["cargo", "build", "--release", "-p", "reco-ffi"], cwd=ROOT, env=env, check=True)
    # компоновщик для NativeAOT .NET ищет через vswhere
    env = {**os.environ, "PATH": os.pathsep.join([os.environ["PATH"], str(VSWHERE.parent)])}
    out, ready = ROOT / "target/ui/out", ROOT / "target/release/ui"
    shutil.rmtree(out, ignore_errors=True)
    subprocess.run(["dotnet", "publish", "Reco.App/Reco.App.csproj", "-c", "Release", "-r", "win-x64", "--nologo", "-v", "q",
                    f"-p:Version={version()}", "-o", str(out)], cwd=ROOT / "ui/windows", env=env, check=True)
    shutil.copy2(ROOT / "target/release/reco_ffi.dll", out)
    shutil.copytree(out, ready, dirs_exist_ok=True, ignore=shutil.ignore_patterns("*.pdb"))
    for old in [p for p in ready.rglob("*") if p.is_file() and not (out / p.relative_to(ready)).exists()]:
        old.unlink()


if __name__ == "__main__":
    if sys.argv[1:] == ["window"]:
        try:
            window()
        except subprocess.CalledProcessError as e:
            sys.exit(e.returncode)
        sys.exit()
    sys.exit(subprocess.run(["cargo", *(sys.argv[1:] or ["build", "--release"])], cwd=ROOT, env=environment()).returncode)
