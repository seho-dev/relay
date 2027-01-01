from pathlib import Path
from shutil import copytree, rmtree
from tempfile import TemporaryDirectory


def sync() -> None:
    relay_dir = Path(__file__).resolve().parents[1]
    source_dir = relay_dir.parent / "nsh" / "skills"
    target_dir = relay_dir / ".opencode" / "skills"
    skills = ("nsh", "nsh-design-guides")

    for skill in skills:
        source = source_dir / skill / "SKILL.md"
        if not source.is_file():
            raise SystemExit(f"Missing skill: {source}")

    target_dir.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=target_dir) as staging:
        for skill in skills:
            copytree(source_dir / skill, Path(staging) / skill, symlinks=True)
        for skill in skills:
            target = target_dir / skill
            if target.is_dir() and not target.is_symlink():
                rmtree(target)
            else:
                target.unlink(missing_ok=True)
            (Path(staging) / skill).rename(target)


if __name__ == "__main__":
    sync()
