"""Как Reco узнаёт голоса на твоих встречах: на копии, без записи и без итогов. Полминуты на час записей.

    python tools/check_voices.py [ПАПКА_ВСТРЕЧ]

Прогоняй после перемены порогов в crates/reco-core/src/people.rs и когда появились встречи из новой программы.
Звук берётся жёсткой ссылкой, остальное копируется, наружу ничего не уходит. В конце сверяется, что оригиналы прежние.
Нужны модели: из `Reco/models` или из папки в `RECO_MODELS`, и модель голосов среди них.
"""
import hashlib
import json
import os
import pathlib
import shutil
import sys

from check_capture import WORK
from check_processing import MODELS, PRINTS, ask, prepare


def sums(root):
    """Звук большой, поэтому у него сверяются размер и время."""
    files = sorted(p for p in root.rglob("*") if p.is_file())
    return {str(p): (p.stat().st_size, p.stat().st_mtime_ns, b"" if p.suffix == ".opus" else hashlib.sha256(p.read_bytes()).digest()) for p in files}


def show(title, root):
    print(title)
    for folder in sorted(p for p in root.iterdir() if not p.name.startswith(".")):
        read = lambda name: json.loads((folder / name).read_text("utf-8")) if (folder / name).exists() else {}
        cast, state = read("speakers.json"), read(".reco.json")
        auto, like = cast.get("sources", {}).get("voices", {}), state.get("like", {})
        names = [f"{n} — {name}{', по голосу' if n in auto else ''}" for n, name in cast.get("voices", {}).items()]
        names += [f"{n} — похоже, {name}" for n, name in like.items()]
        print(f"  {folder.name}: {'; '.join(names) or 'никто не назван'}")


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    source = pathlib.Path(sys.argv[1]) if sys.argv[1:] else pathlib.Path.home() / "Reco/meetings"
    assert any(MODELS.glob(PRINTS + "*")), f"в {MODELS} нет модели голосов: скачай её в меню Reco"
    before = sums(source)
    reco = prepare("voices-real", apps=[], summary=None, calendar=False, keep_audio_days=None)
    root = reco.home / "meetings"
    # отпечатки снимаются только с расшифрованной встречи, у которой остался звук
    fit = [d for d in source.iterdir() if (d / "transcript.json").exists() and (d / "call.opus").exists()]
    for folder in fit:
        (root / folder.name).mkdir(parents=True)
        for path in folder.iterdir():
            (os.link if path.suffix == ".opus" else shutil.copy2)(path, root / folder.name / path.name)
        state = root / folder.name / ".reco.json"
        if state.exists():
            old = json.loads(state.read_text("utf-8"))
            state.write_text(json.dumps({k: v for k, v in old.items() if k not in ("prints", "like")}), "utf-8")
    show("Было", root)
    reco.start()
    print("Отпечатки")
    for i in range(len(fit)):
        e = reco.wait("voices.printed", 60, count=i + 1)
        print(f"  {e['folder']}: голосов {e['voices']}, с отпечатком {e['prints']}, за {e['ms'] / 1000:.1f} с, пик {e['peak_mb']:.0f} МБ")
    last = reco.wait("voices.matched", count=len(fit) + 1)
    show("Стало", root)
    print("Решения")
    for j in last["judged"]:
        print("  ", json.dumps(j, ensure_ascii=False))
    print("Знакомых голосов:", len(ask(reco, "people")))
    reco.quit()
    broken = [e for e in reco.events() if e["lvl"] == "error"]
    assert not broken, broken
    assert sums(source) == before, "оригиналы изменились"
    shutil.rmtree(WORK)
    print("Оригиналы прежние, копия удалена")


if __name__ == "__main__":
    main()
