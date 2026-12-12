"""Bundle the two verified CLI archives without executing or rebuilding them."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import tarfile
import zipfile


ROOT = Path(__file__).resolve().parents[1]
NOTICES = ("Dependencies.txt", "Rust-library.html")


def sha256(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def release_files(folder):
    files = ("runfader-windows-x86_64.zip", "runfader-linux-x86_64.tar.gz")
    checks = (folder / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
    for name in files:
        entries = [line for line in checks if line.endswith("  " + name)]
        if entries != [f"{sha256(folder / name)}  {name}"]:
            raise ValueError(f"Missing, duplicate or incorrect SHA256SUMS entry for {name}")
    return tuple(folder / name for name in files)


def contents(folder, manifest):
    windows, linux = release_files(folder)
    files = {
        "manifest.json": (json.dumps(manifest, indent=2) + "\n").encode(),
        "icon.png": (ROOT / "extension/media/runfader.png").read_bytes(),
        "terminal.png": (ROOT / "docs/media/dashboard.png").read_bytes(),
        "all-projects.png": (ROOT / "docs/all-projects.png").read_bytes(),
    }
    # Keep both dependency notices. The Windows build has extra dependencies.
    with zipfile.ZipFile(windows) as win, tarfile.open(linux, "r:gz") as lin:
        def read_linux(name):
            item = lin.getmember(name)
            if not item.isfile():
                raise ValueError(f"Expected a regular file for {name}")
            return lin.extractfile(item).read()

        files["LICENSE"] = win.read("LICENSE")
        if files["LICENSE"].replace(b"\r\n", b"\n") != read_linux("LICENSE").replace(b"\r\n", b"\n"):
            raise ValueError("The two archives have different licenses")
        files["server/runfader.exe"] = win.read("runfader.exe")
        files["server/runfader"] = read_linux("runfader")
        for name in NOTICES:
            files[f"notices/win32-x64/{name}"] = win.read(f"notices/{name}")
            files[f"notices/linux-x64/{name}"] = read_linux(f"notices/{name}")
    return files


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path, help="Directory with both archives and SHA256SUMS")
    parser.add_argument("--out", type=Path, help="Output directory (defaults to release directory)")
    args = parser.parse_args()
    manifest = json.loads((ROOT / "mcpb/manifest.json").read_text(encoding="utf-8"))
    extension = json.loads((ROOT / "extension/package.json").read_text(encoding="utf-8"))
    version = manifest["version"]
    if version != extension["version"] or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("Check the version in the MCPB and VS Code manifests")
    files = contents(args.release, manifest)
    output = args.out or args.release
    output.mkdir(parents=True, exist_ok=True)
    target = output / f"runfader-{version}.mcpb"
    # Stable timestamps and explicit Unix modes, including when packaging on Windows.
    with zipfile.ZipFile(target, "x") as archive:
        for name, data in sorted(files.items()):
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = (0o100755 if name.startswith("server/") else 0o100644) << 16
            archive.writestr(entry, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    print(f"{sha256(target)}  {target.name}")


if __name__ == "__main__":
    main()
