import argparse
import os
import plistlib
import shutil
import subprocess
import tarfile
from pathlib import Path
from tempfile import TemporaryDirectory


def verify_app(app: Path, version: str) -> None:
    with (app / "Contents/Info.plist").open("rb") as plist:
        info = plistlib.load(plist)
    if info["CFBundleShortVersionString"] != version:
        raise ValueError(f"Expected app version {version}, got {info['CFBundleShortVersionString']}")
    executable = app / "Contents/MacOS" / info["CFBundleExecutable"]
    subprocess.run(["lipo", executable, "-verify_arch", "arm64"], check=True)
    subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
    signature = subprocess.check_output(["codesign", "-dv", app], stderr=subprocess.STDOUT, text=True)
    if "Signature=adhoc" not in signature.splitlines():
        raise ValueError(f"Expected an ad-hoc signature on {app}")


def package(binary: Path, output: Path, version: str) -> None:
    if not binary.is_file() or not os.access(binary, os.X_OK):
        raise ValueError(f"Missing or non-executable relayd binary: {binary}")

    license_file = Path("LICENSE")
    output.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(prefix="relay-macos-", dir=os.environ.get("RUNNER_TEMP")) as temp:
        scratch = Path(temp)
        build_dir = scratch / "build"
        subprocess.run([
            "nsh", "package", "--target", "macos", "--arch", "arm64",
            "--app-version", version, "--sign", "-", "--out", build_dir,
        ], check=True)
        app_dir = scratch / "app"
        app_dir.mkdir()
        app = (build_dir / "Relay.app").rename(app_dir / "Relay.app")
        verify_app(app, version)

        relayd = scratch / "relayd"
        shutil.copyfile(binary, relayd)
        relayd.chmod(0o755)
        subprocess.run(["lipo", relayd, "-verify_arch", "arm64"], check=True)
        subprocess.run(["codesign", "--force", "--sign", "-", relayd], check=True)
        subprocess.run(["codesign", "--verify", "--strict", relayd], check=True)

        (app_dir / "Applications").symlink_to("/Applications")
        shutil.copyfile(license_file, app_dir / "LICENSE")
        image = output / "relay-macos-arm64.dmg"
        subprocess.run([
            "hdiutil", "create", "-ov", "-srcfolder", app_dir, "-volname", "Relay",
            "-fs", "HFS+", "-format", "UDZO", image,
        ], check=True)
        verify = scratch / "verify"
        verify.mkdir()
        subprocess.run([
            "hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen",
            "-mount", "required", "-mountpoint", verify, image,
        ], check=True)
        try:
            verify_app(verify / "Relay.app", version)
            link = verify / "Applications"
            if not link.is_symlink() or os.readlink(link) != "/Applications":
                raise ValueError("App DMG must link Applications to /Applications")
            if (verify / "LICENSE").read_bytes() != license_file.read_bytes():
                raise ValueError("App DMG LICENSE does not match the repository LICENSE")
        finally:
            subprocess.run(["hdiutil", "detach", verify], check=True)

        with tarfile.open(output / "relayd-macos-arm64.tar.gz", "w:gz", format=tarfile.USTAR_FORMAT) as tar:
            tar.add(relayd, arcname="relayd")
            tar.add(license_file, arcname="LICENSE")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Package and verify the macOS Relay App and daemon.")
    parser.add_argument("input", type=Path, help="Path to the built arm64 relayd binary")
    parser.add_argument("output_dir", metavar="output-dir", type=Path, help="Release assets directory")
    parser.add_argument("version", help="Release version (X.Y.Z)")
    args = parser.parse_args()
    package(args.input, args.output_dir, args.version)
