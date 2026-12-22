"""Relocate native macOS libraries before signing the containing app."""
from __future__ import annotations

import hashlib
import json
import plistlib
import os
from pathlib import Path
import re
import shutil
import subprocess


def run(*args):
    subprocess.run(args, check=True)


def macho_copier(stage: Path, lib: Path, transformations: list, prefix: str = ''):
    copied: dict[Path, Path] = {}
    def copy_macho(original: Path, destination: Path):
        original = original.resolve()
        if original in copied:
            return copied[original]
        if destination.exists() or destination.is_symlink():
            raise ValueError(f'Conflicting library basename: {destination.name}')
        copied[original] = destination
        shutil.copy2(original, destination)
        destination.chmod(destination.stat().st_mode | 0o200)
        deps = subprocess.check_output(['otool', '-L', str(original)], text=True).splitlines()[1:]
        for line in deps:
            dependency = line.strip().split(' (', 1)[0]
            if dependency.startswith(('/usr/lib/', '/System/Library/')):
                continue
            if Path(dependency).resolve() == original or dependency == '@rpath/' + original.name:
                run('install_name_tool', '-id', '@rpath/' + destination.name, str(destination))
                continue
            if not dependency.startswith('/'):
                raise ValueError(f'Unresolved dependency {dependency} in {original}')
            target = copy_macho(Path(dependency), lib / (prefix + Path(dependency).name))
            relative = os.path.relpath(target, destination.parent)
            run('install_name_tool', '-change', dependency, '@loader_path/' + relative, str(destination))
        run('codesign', '--force', '--sign', '-', str(destination))
        transformations.append({'source_path': str(original), 'source_sha256': hashlib.sha256(original.read_bytes()).hexdigest(), 'bundle_relative_path': str(destination.relative_to(stage)), 'packaged_sha256': hashlib.sha256(destination.read_bytes()).hexdigest(), 'operations': ['copy', 'install_name_tool relocation', 'ad-hoc codesign'], 'license_reviewed': False})
        return destination
    return copy_macho


FIDO = 'libfido2.1.dylib'
PREFIX = 'libfido2-dep-'


def fido_libraries(contents: Path):
    frameworks = contents / 'Frameworks'
    files = sorted(frameworks.glob(PREFIX + '*.dylib'))
    primary = frameworks / FIDO
    if primary.exists() or primary.is_symlink() or files:
        files.append(primary)
    for path in files:
        if not path.is_file() or path.is_symlink():
            raise ValueError(f'Invalid FIDO2 library: {path}')
    return files


def copy_paired_fido(source: Path, contents: Path):
    """An installation or rollback only consumes the chosen signed desktop."""
    for library in fido_libraries(source):
        target = contents / 'Frameworks' / library.name
        target.parent.mkdir(exist_ok=True)
        shutil.copy2(library, target)
    notices = source / 'Resources/FIDO2'
    if notices.is_dir():
        shutil.copytree(notices, contents / 'Resources/FIDO2')


def package_fido(contents: Path, source: Path, *, receipt: Path | None = None):
    prefix = Path(subprocess.check_output(['brew', '--prefix', 'libfido2'], text=True).strip())
    lib = contents / 'Frameworks'
    lib.mkdir(exist_ok=True)
    changes = []
    copy_macho = macho_copier(contents, lib, changes, PREFIX)
    primary = copy_macho(prefix / 'lib' / FIDO, lib / FIDO)
    abi = (source / 'crates/polar-fido-client/src/native.rs').read_text()
    symbols = set(re.findall(r'^\s*(fido_\w+)\(', abi, re.MULTILINE))
    exported = subprocess.check_output(['nm', '-arch', 'arm64', '-gjU', str(primary)], text=True)
    missing = symbols - {line.removeprefix('_') for line in exported.splitlines()}
    if not symbols or missing:
        raise ValueError(f'Incomplete libfido2 ABI: {sorted(missing)}')
    notices = contents / 'Resources/FIDO2'
    notices.mkdir(parents=True, exist_ok=True)
    for item in changes:
        path = contents / item['bundle_relative_path']
        run('lipo', str(path), '-verify_arch', 'arm64')
        keg = Path(item['source_path']).parents[1]
        licenses = [p for p in keg.iterdir() if p.is_file() and
                    p.name.upper().startswith(('LICENSE', 'COPYING', 'NOTICE'))]
        if not licenses:
            raise ValueError(f'Missing license for {path.name}')
        for notice in licenses:
            shutil.copyfile(notice, notices / (path.name + '-' + notice.name))
    if receipt is not None:
        # Keep build-machine paths outside the signed app.
        data = json.loads(receipt.read_text())
        data['fido_transformations'] = changes
        receipt.write_text(json.dumps(data, indent=2) + '\n')
    return fido_libraries(contents)


def host_info(version="0.1.0"):
    return {
            "CFBundleIdentifier": "com.polarealm.polar-station.host", "CFBundleName": "Polar Station Host",
            "CFBundleExecutable": "polar-station-host", "CFBundlePackageType": "APPL",
            "CFBundleVersion": version, "CFBundleShortVersionString": version,
            "LSMinimumSystemVersion": "15.0", "LSUIElement": True,
            "NSAppleEventsUsageDescription": "Send the Codex completion notifications you enable through Messages.",
    }


def embed_host(app: Path, executable: Path) -> Path:
    """Prepare the same self-contained Host before any platform signing."""
    contents = app / "Contents"
    host = contents / "Helpers/Polar Station Host.app"
    binary = host / "Contents/MacOS/polar-station-host"
    binary.parent.mkdir(parents=True)
    shutil.copy2(executable, binary)
    binary.chmod(0o755)
    version = plistlib.loads((contents / "Info.plist").read_bytes())["CFBundleShortVersionString"]
    (host / "Contents/Info.plist").write_bytes(plistlib.dumps(host_info(version)))
    copy_paired_fido(contents, host / "Contents")
    return host
