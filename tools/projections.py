"""Doctor-owned projection health/repair transport through Forge artifacts."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import shutil
import stat
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
NAMES = ('current', 'stale', 'missing', 'renderer-outdated', 'source-unavailable',
         'target-occupied', 'manual-divergence', 'malformed-mixed-projection',
         'failed-validation', 'blocked-repair')


def selected_compiler(family: Path) -> Path:
    """Pin Forge's native runtime to the compiler selected for this provider."""
    selected = (os.environ.get('MNCS_BIN') or os.environ.get('MNCS_CLI')
                or str(family / 'mncs-language/target/release/mncs'))
    # Forge's NativeForgeAdapter consumes MNCS_CLI; Environment and Store
    # provide the selected toolchain as MNCS_BIN. Keep the provider compiler,
    # embed library, and Forge runtime on the same admitted binary.
    os.environ['MNCS_CLI'] = selected
    return Path(selected)


def selected_forge_root(family: Path) -> Path:
    """Use the Forge checkout admitted by Environment when one is bound."""
    selected = os.environ.get('MNCS_FORGE_ROOT') or str(family / 'mncs-forge')
    return Path(selected)


def selected_provider_python(family: Path) -> Path:
    """Select Forge's Python runtime from Environment or its family checkout."""
    selected = os.environ.get('MNCS_FORGE_PYTHON')
    if selected:
        return Path(selected)
    return selected_forge_root(family) / '.venv/bin/python'


def reexec_for_forge_runtime(family: Path, argv: list[str]) -> None:
    """Relaunch at the bounded process boundary with Forge's dependencies."""
    runtime = selected_provider_python(family)
    if not runtime.is_file():
        raise FileNotFoundError(f'declared Forge Python runtime is missing: {runtime}')
    runtime = runtime.expanduser().absolute()
    current = Path(sys.executable).expanduser().absolute()
    if runtime == current:
        return
    os.execv(str(runtime), [str(runtime), str(Path(__file__).resolve()), *argv])


def configure_native_application_cache(provider_cache: Path) -> Path:
    """Keep Forge's generated native applications in the invocation cache."""
    configured = os.environ.get('MNCS_NATIVE_APPLICATION_CACHE_DIR')
    selected = Path(configured) if configured else provider_cache / 'native-applications'
    if not configured:
        os.environ['MNCS_NATIVE_APPLICATION_CACHE_DIR'] = str(selected)
    return selected


def configure_forge_dependency_roots(family: Path) -> None:
    """Preserve explicit dependency selections and fill sibling workspace roots."""
    if not os.environ.get('MNCS_LANGUAGE_ROOT'):
        language = family / 'mncs-language'
        if (language / 'Cargo.toml').is_file():
            os.environ['MNCS_LANGUAGE_ROOT'] = str(language)
    if not os.environ.get('MNCS_STDLIB_ROOT'):
        stdlib = family / 'mncs-stdlib'
        if (stdlib / 'library').is_dir():
            os.environ['MNCS_STDLIB_ROOT'] = str(stdlib)


def _forge_package_identity(package_root: Path) -> str:
    """Hash Forge's source package while ignoring interpreter bytecode."""
    if package_root.is_symlink():
        raise ValueError('selected Forge source package is not a regular directory')
    package_root = package_root.resolve(strict=True)
    if not package_root.is_dir():
        raise ValueError('selected Forge source package is not a regular directory')
    digest = hashlib.sha256()
    for path in sorted(package_root.rglob('*')):
        if '__pycache__' in path.parts or path.suffix == '.pyc':
            continue
        metadata = path.lstat()
        if path.is_symlink():
            raise ValueError('selected Forge source package contains a symlink')
        relative = path.relative_to(package_root).as_posix().encode('utf-8')
        if path.is_dir():
            digest.update(b'D')
            digest.update(len(relative).to_bytes(8, 'big'))
            digest.update(relative)
            continue
        if not path.is_file():
            raise ValueError('selected Forge source package contains a special file')
        digest.update(b'F')
        digest.update(len(relative).to_bytes(8, 'big'))
        digest.update(relative)
        digest.update(metadata.st_size.to_bytes(8, 'big'))
        with path.open('rb') as stream:
            while chunk := stream.read(1024 * 1024):
                digest.update(chunk)
    return digest.hexdigest()


def writable_forge_runtime_root(source_root: Path, provider_cache: Path) -> Path:
    """Snapshot the admitted Forge package into the writable provider cache.

    Environment mounts dependency checkouts read-only. Forge keeps compiler
    scratch beside its root, so execute the exact admitted package snapshot
    from a content-addressed writable root while retaining its selected venv.
    """
    source_root = source_root.expanduser().resolve(strict=True)
    source_package = source_root / 'src' / 'mncs_forge'
    identity = _forge_package_identity(source_package)
    provider_cache = provider_cache.expanduser()
    provider_cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    cache_root = provider_cache.resolve(strict=True)
    if cache_root.is_relative_to(source_root) or source_root.is_relative_to(cache_root):
        raise ValueError('Forge runtime cache must be separate from the selected checkout')
    snapshots = cache_root / 'forge-source'
    snapshots.mkdir(mode=0o700, exist_ok=True)
    metadata = snapshots.lstat()
    if not stat.S_ISDIR(metadata.st_mode) or metadata.st_uid != os.getuid():
        raise ValueError('Forge runtime cache is not an owned directory')
    runtime_root = snapshots / identity
    runtime_package = runtime_root / 'src' / 'mncs_forge'
    try:
        runtime_metadata = runtime_root.lstat()
    except FileNotFoundError:
        runtime_metadata = None
    if runtime_metadata is not None:
        if (not stat.S_ISDIR(runtime_metadata.st_mode)
                or runtime_metadata.st_uid != os.getuid()
                or _forge_package_identity(runtime_package) != identity):
            raise ValueError('cached Forge runtime snapshot failed content verification')
        return runtime_root

    staging: Path | None = Path(tempfile.mkdtemp(prefix='.forge-source-', dir=snapshots))
    try:
        (staging / 'src').mkdir(mode=0o700)
        shutil.copytree(
            source_package,
            staging / 'src' / 'mncs_forge',
            ignore=shutil.ignore_patterns('__pycache__', '*.pyc'),
        )
        if (_forge_package_identity(staging / 'src' / 'mncs_forge') != identity
                or _forge_package_identity(source_package) != identity):
            raise RuntimeError('selected Forge source changed while taking its runtime snapshot')
        try:
            os.rename(staging, runtime_root)
            staging = None
        except OSError:
            runtime_metadata = runtime_root.lstat()
            if not stat.S_ISDIR(runtime_metadata.st_mode) or runtime_metadata.st_uid != os.getuid():
                raise
            if _forge_package_identity(runtime_package) != identity:
                raise ValueError('concurrent Forge runtime snapshot failed verification')
    finally:
        if staging is not None and staging.exists():
            shutil.rmtree(staging)
    return runtime_root


@contextmanager
def forge_runtime(source_root: Path, cache: Path):
    """Keep transient source and compiler scratch out of published Store records."""
    if not os.environ.get('MNCS_ENV_SESSION_ARTIFACT_DIR'):
        yield writable_forge_runtime_root(source_root, cache)
        return
    cache.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='.doctor-runtime-', dir=cache) as scratch:
        yield writable_forge_runtime_root(source_root, Path(scratch))


def main(argv=None):
    family = Path(os.environ.get('MNCS_WORKSPACE_ROOT', ROOT.parent))
    reexec_for_forge_runtime(family, list(sys.argv[1:] if argv is None else argv))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--facts-json', required=True)
    args = parser.parse_args(argv)
    forge_source_root = selected_forge_root(family)
    spec = json.loads((ROOT / '.mncs/projection-artifact.json').read_text())
    compiler = selected_compiler(family)
    cache = Path(os.environ.get('MNCS_PROVIDER_CACHE', str(Path.home() / '.cache/mncs-doctor/projections')))
    configure_forge_dependency_roots(family)
    with forge_runtime(forge_source_root, cache) as forge_root:
        # Forge keys generated applications by the changing runtime root.
        # Persist the provider artifact, not one application per invocation.
        configure_native_application_cache(
            forge_root if os.environ.get('MNCS_ENV_SESSION_ARTIFACT_DIR') else cache
        )
        return run_projection(family, spec, compiler, cache, forge_root, args)


def run_projection(family, spec, compiler, cache, forge_root, args):
    os.environ['MNCS_FORGE_ROOT'] = str(forge_root)
    sys.path.insert(0, str(forge_root / 'src'))
    from mncs_forge.provider_artifacts import ProviderArtifact, integer
    provider = ProviderArtifact(spec, roots={'mncs-doctor': ROOT, 'MNCS-Commons': family / 'MNCS-Commons'},
        compiler=compiler, embed=compiler.parent / 'libmncs_embed.so', cache=cache)
    request = json.loads(args.facts_json)
    try:
        if 'structure' in request:
            result, receipt = provider.call('doctor.projection.v1', 'structure_conformance',
                [integer(v) for v in request['structure']])
            verdict = result['returned'][0]['integer']['value']
            print(json.dumps({'schema_version': 'mncs.projection-structure/1',
                'state': {0: 'fail', 1: 'pass', 2: 'unknown'}[verdict], 'provenance': receipt['identity']}))
            return 0
        result, receipt = provider.call('doctor.projection.v1', 'health', [integer(v) for v in request['health']])
        status = result['returned'][0]['integer']['value']
        result, repair_receipt = provider.call('doctor.projection.v1', 'repair',
            [integer(status)] + [integer(v) for v in request['repair']])
        decision = result['returned'][0]['integer']['value']
        print(json.dumps({'schema_version': 'mncs.projection-health/1', 'status': NAMES[status],
                         'code': status, 'repair': decision, 'provenance': [receipt, repair_receipt]}))
    finally:
        provider.close()
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
