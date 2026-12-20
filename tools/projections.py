"""Doctor-owned projection health/repair transport through Forge artifacts."""
from __future__ import annotations
import argparse
import json
import os
import sys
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
    if runtime.resolve() == Path(sys.executable).resolve():
        return
    os.execv(str(runtime), [str(runtime), str(Path(__file__).resolve()), *argv])


def configure_native_application_cache(provider_cache: Path) -> Path:
    """Keep Forge's generated native applications in the invocation cache."""
    configured = os.environ.get('MNCS_NATIVE_APPLICATION_CACHE_DIR')
    selected = Path(configured) if configured else provider_cache / 'native-applications'
    if not configured:
        os.environ['MNCS_NATIVE_APPLICATION_CACHE_DIR'] = str(selected)
    return selected


def main(argv=None):
    family = Path(os.environ.get('MNCS_WORKSPACE_ROOT', ROOT.parent))
    reexec_for_forge_runtime(family, list(sys.argv[1:] if argv is None else argv))
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--facts-json', required=True)
    args = parser.parse_args(argv)
    forge_root = selected_forge_root(family)
    sys.path.insert(0, str(forge_root / 'src'))
    from mncs_forge.provider_artifacts import ProviderArtifact, integer
    spec = json.loads((ROOT / '.mncs/projection-artifact.json').read_text())
    compiler = selected_compiler(family)
    cache = Path(os.environ.get('MNCS_PROVIDER_CACHE', str(Path.home() / '.cache/mncs-doctor/projections')))
    configure_native_application_cache(cache)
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
