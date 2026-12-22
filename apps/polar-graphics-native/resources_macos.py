"""Package the prebuilt macOS Idea Tree GPU runtime for the signed Station app."""
from __future__ import annotations
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import uuid
import tempfile
from resources import digest, materialize_browsing_config
try:
    from build_cache import graphics_inputs, graphics_reusable, record_graphics
except ImportError:
    from build_cache import graphics_inputs, graphics_reusable, record_graphics


def run(*args: str, **kwargs):
    return subprocess.run(args, check=True, **kwargs)


def _binary_uuid(path: Path) -> str:
    # Station builds one architecture per app.
    output = subprocess.check_output(['xcrun', 'dwarfdump', '--uuid', str(path)], text=True)
    line, = output.splitlines()
    return str(uuid.UUID(line.split()[1])).upper()


def _archive_symbols(binary: Path, symbols: Path, archive: Path):
    identifier = _binary_uuid(binary)
    if _binary_uuid(symbols) != identifier:
        raise ValueError(f'Mismatched debug symbols for {binary.name}')
    destination = archive / identifier / symbols.name
    if not destination.exists():
        destination.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=destination.parent) as tmp:
            staged = Path(tmp) / symbols.name
            shutil.copytree(symbols, staged)
            staged.rename(destination)
    elif _binary_uuid(destination) != identifier:
        raise ValueError(f'Invalid archived symbols for {binary.name}')


def prepare_bundle(app: Path, compiled_app: Path, release: bool):
    """Prepare only the disposable app copy, before the first signing snapshot."""
    contents = app / 'Contents'
    graphics = contents / 'Resources/graphics'
    receipt = app.parent / 'graphics/provenance.json'
    receipt.parent.mkdir(exist_ok=True)
    (graphics / 'provenance.json').replace(receipt)
    if not release:
        return

    main = contents / 'MacOS/Polar Station'
    plugin = contents / 'PlugIns/DockTilePlugin.plugin/Contents'
    archive = app.parent / 'symbols'
    _archive_symbols(main, compiled_app.with_suffix('.app.dSYM'), archive)
    dock_symbols = compiled_app.parent / 'DockTilePlugin.plugin.dSYM'
    if dock_symbols.is_dir():
        _archive_symbols(plugin / 'MacOS/DockTilePlugin', dock_symbols, archive)
    for binary in (main, graphics / 'libgodot.dylib'):
        before = binary.stat().st_size
        run('xcrun', 'strip', '-x', str(binary))
        print(f'{binary.name} bytes before={before} after={binary.stat().st_size}', flush=True)

    # Each bundle resolves images locally. Share only byte-identical catalogs.
    catalog = contents / 'Resources/Assets.car'
    dock = plugin / 'Resources/Assets.car'
    if (catalog.is_file() and dock.is_file() and not catalog.is_symlink() and not dock.is_symlink()
            and catalog.stat().st_size == dock.stat().st_size and catalog.read_bytes() == dock.read_bytes()):
        with tempfile.TemporaryDirectory(dir=dock.parent) as tmp:
            shared = Path(tmp) / dock.name
            os.link(catalog, shared)
            shared.replace(dock)


def package(source: Path, godot: Path, editor: Path, extension: Path, graphviz: Path, output: Path):
    inputs = graphics_inputs(source, godot, editor, extension, graphviz, __file__)
    if graphics_reusable(output, inputs, digest):
        return
    version = subprocess.check_output([str(editor), '--version'], text=True).strip()
    if not version.startswith('4.7.2.stable'):
        raise ValueError('Expected pinned Godot 4.7.2 editor')
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.graphics-', dir=output.parent) as temporary:
        stage = Path(temporary) / 'graphics'
        stage.mkdir()
        shutil.copytree(source / 'apps/polar-graphics-native/licenses', stage / 'licenses')
        for license in (source / 'crates/polar-force-layout-core/upstream').glob('*/LICENSE'):
            shutil.copy2(license, stage / 'licenses' / (license.parent.name + '-LICENSE'))
        shutil.copy2(godot, stage / 'libgodot.dylib')
        run('install_name_tool', '-id', '@rpath/libgodot.dylib', str(stage / 'libgodot.dylib'))
        shutil.copytree(source / 'apps/polar-ideacave-godot', stage / 'project',
                        ignore=shutil.ignore_patterns('.godot', '*.uid', '*.so', '*.dylib', 'AGENTS.md', 'IMPORT.json', 'test-fixtures', '*_selftest.gd', '*_test.gd'))
        materialize_browsing_config(source, stage / 'project')
        shutil.copy2(extension, stage / 'project/native/libpolar_graphics_godot.dylib')
        run('install_name_tool', '-id', '@rpath/libpolar_graphics_godot.dylib', str(stage / 'project/native/libpolar_graphics_godot.dylib'))
        lib = stage / 'graphviz/lib'
        lib.mkdir(parents=True)
        (stage / 'graphviz/bin').mkdir()
        from macho_bundle import macho_copier
        transformations = []
        copy_macho = macho_copier(stage, lib, transformations)
        copy_macho(graphviz / 'bin/dot', stage / 'graphviz/bin/dot.bin')
        for pattern in ('libgvplugin_core.*.dylib', 'libgvplugin_dot_layout.*.dylib', 'libgvplugin_neato_layout.*.dylib'):
            candidates = sorted((graphviz / 'lib/graphviz').glob(pattern))
            if not candidates:
                raise ValueError(f'Missing Graphviz plugin {pattern}')
            copy_macho(candidates[0], lib / candidates[0].name)
        wrapper = stage / 'graphviz/bin/dot'
        wrapper.write_text('''#!/bin/sh
set -eu
base=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
export GVBINDIR="$base/lib"
exec "$base/bin/dot.bin" -Kdot "$@"
''')
        wrapper.chmod(0o755)
        for license in graphviz.glob('*LICENSE*'):
            shutil.copy2(license, stage / 'licenses' / ('graphviz-' + license.name))
        run(str(wrapper), '-c')
        for engine in ('dot', 'neato'):
            run(str(wrapper), '-K' + engine, '-Tplain', input=b'digraph { a -> b }', stdout=subprocess.DEVNULL)
        (stage / 'project/.godot').mkdir()
        (stage / 'project/.godot/extension_list.cfg').write_text('res://native/polar_force_layout.gdextension\n')
        run('codesign', '--force', '--sign', '-', str(stage / 'project/native/libpolar_graphics_godot.dylib'))
        run(str(editor), '--headless', '--path', str(stage / 'project'), '--editor', '--import')
        run(str(editor), '--headless', '--path', str(stage / 'project'), '--check-only', '--script', 'res://itree_workspace.gd')
        shutil.rmtree(stage / 'project/.godot/editor', ignore_errors=True)
        shutil.rmtree(stage / 'project/.godot/shader_cache', ignore_errors=True)
        receipt = {'schema': 'polar.graphics.macos-bundle.v1', 'godot_commit': 'ed1daf0bf001b61586d9930840f2f1394092c079',
                   'source_commit': 'local',
                   'macos_lifecycle_patch': 'OS_MacOS_Headless (host owns NSApplication)',
                   'inputs': {name: hashlib.sha256(path.read_bytes()).hexdigest() for name, path in [('libgodot', godot), ('gdextension', extension), ('editor', editor)]}}
        receipt['graphviz_transformations'] = transformations
        (stage / 'provenance.json').write_text(json.dumps(receipt, indent=2) + '\n')
        digest(stage)
        if output.exists():
            output.rename(Path(temporary) / 'old')
        stage.rename(output)
    record_graphics(output, inputs, digest)
    print(digest(output))


