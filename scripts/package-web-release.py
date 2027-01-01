import argparse
import gzip
import hashlib
import json
import re
import tarfile
from pathlib import Path


def package(site: Path, output: Path, version: str) -> None:
    requirement = json.loads(Path("relay.config.json").read_text())["relaydVersion"]
    if not isinstance(requirement, str) or not requirement.strip():
        raise ValueError("relaydVersion must be a nonempty Cargo SemVer requirement")

    output.mkdir(parents=True, exist_ok=True)
    archive = output / "relay-web.tar.gz"
    with tarfile.open(archive, "w:gz", format=tarfile.USTAR_FORMAT, dereference=True) as tar:
        for path in sorted(site.rglob("*")):
            if path.is_symlink() or not (path.is_file() or path.is_dir()):
                raise ValueError(f"Unexpected Web package entry: {path}")
            if path.is_file():
                tar.add(path, arcname=path.relative_to(site).as_posix(), recursive=False)

    if archive.stat().st_size > 64 * 1024**2:
        raise ValueError("Web archive exceeds 64 MiB compressed")
    with gzip.open(archive, "rb") as stream:
        size = 0
        while chunk := stream.read(1024**2):
            size += len(chunk)
            if size > 256 * 1024**2:
                raise ValueError("Web archive exceeds 256 MiB uncompressed")

    with tarfile.open(archive, "r:gz") as tar:
        index = tar.extractfile("index.html").read().decode("utf-8")
        match = re.search(r'<script type="application/json" id="nsh-app">(.*?)</script>', index, re.S)
        start = re.search(r'<script type="module" src="([^"]+)"', index)
        if not match or not start:
            raise ValueError("index.html is missing NSH app metadata or its startup script")
        app = {**json.loads(match[1]), "start": start[1]}
        for key, pattern in (
            ("start", r"nsh-start\.[0-9a-f]+\.js"),
            ("code", r"app\.[0-9a-f]+\.js"),
            ("runtime", r"nsh\.[0-9a-f]+\.js"),
            ("wasm", r"nsh\.[0-9a-f]+\.wasm"),
        ):
            name = app[key].removeprefix("./")
            if not re.fullmatch(pattern, name) or not tar.getmember(name).size:
                raise ValueError(f"Missing or invalid NSH {key} asset: {name}")
            if key == "wasm" and tar.extractfile(name).read(8) != b"\x00asm\x01\x00\x00\x00":
                raise ValueError(f"Invalid WebAssembly header: {name}")

    manifest = {
        "version": version,
        "relaydVersion": requirement,
        "asset": archive.name,
        "sha256": hashlib.sha256(archive.read_bytes()).hexdigest(),
    }
    metadata = (json.dumps(manifest, indent=2) + "\n").encode()
    if len(metadata) > 16 * 1024:
        raise ValueError("Web manifest exceeds 16 KiB")
    (output / "relay-web.json").write_bytes(metadata)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Package and verify the Relay Web release.")
    parser.add_argument("input", type=Path, help="Path to the built Relay Web directory")
    parser.add_argument("output_dir", metavar="output-dir", type=Path, help="Release assets directory")
    parser.add_argument("version", help="Release version (X.Y.Z)")
    args = parser.parse_args()
    package(args.input, args.output_dir, args.version)
