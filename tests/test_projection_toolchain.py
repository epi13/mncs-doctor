import importlib.util
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'tools' / 'projections.py'
SPEC = importlib.util.spec_from_file_location('doctor_projection_provider', SCRIPT)
assert SPEC is not None and SPEC.loader is not None
PROJECTIONS = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROJECTIONS)


class ProjectionToolchainTests(unittest.TestCase):
    def test_environment_selected_binary_pins_forge_cli_over_stale_override(self):
        with patch.dict(os.environ, {
            'MNCS_BIN': '/selected/release/mncs',
            'MNCS_CLI': '/ambient/debug/mncs',
        }, clear=True):
            compiler = PROJECTIONS.selected_compiler(Path('/workspace'))

            self.assertEqual(compiler, Path('/selected/release/mncs'))
            self.assertEqual(os.environ['MNCS_CLI'], '/selected/release/mncs')

    def test_explicit_forge_cli_is_used_when_environment_did_not_bind_mncs_bin(self):
        with patch.dict(os.environ, {'MNCS_CLI': '/operator/mncs'}, clear=True):
            compiler = PROJECTIONS.selected_compiler(Path('/workspace'))

            self.assertEqual(compiler, Path('/operator/mncs'))
            self.assertEqual(os.environ['MNCS_CLI'], '/operator/mncs')

    def test_default_release_binary_is_also_pinned_for_forge(self):
        with patch.dict(os.environ, {}, clear=True):
            compiler = PROJECTIONS.selected_compiler(Path('/workspace'))

            expected = Path('/workspace/mncs-language/target/release/mncs')
            self.assertEqual(compiler, expected)
            self.assertEqual(os.environ['MNCS_CLI'], str(expected))

    def test_environment_selected_forge_checkout_is_used(self):
        with patch.dict(os.environ, {'MNCS_FORGE_ROOT': '/selected/forge'}, clear=True):
            self.assertEqual(
                PROJECTIONS.selected_forge_root(Path('/workspace')),
                Path('/selected/forge'),
            )

    def test_default_forge_checkout_is_family_sibling(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(
                PROJECTIONS.selected_forge_root(Path('/workspace')),
                Path('/workspace/mncs-forge'),
            )

    def test_environment_selected_forge_python_is_used(self):
        with patch.dict(os.environ, {'MNCS_FORGE_PYTHON': '/selected/python'}, clear=True):
            self.assertEqual(
                PROJECTIONS.selected_provider_python(Path('/workspace')),
                Path('/selected/python'),
            )

    def test_default_forge_python_is_in_family_checkout(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(
                PROJECTIONS.selected_provider_python(Path('/workspace')),
                Path('/workspace/mncs-forge/.venv/bin/python'),
            )

    def test_environment_selected_python_reexecs_with_original_arguments(self):
        runtime = Path('/selected/forge/.venv/bin/python')
        with patch.dict(os.environ, {'MNCS_FORGE_PYTHON': str(runtime)}, clear=True), \
                patch.object(PROJECTIONS, 'selected_provider_python', return_value=runtime), \
                patch.object(Path, 'is_file', return_value=True), \
                patch.object(PROJECTIONS.os, 'execv') as execv:
            PROJECTIONS.reexec_for_forge_runtime(Path('/workspace'), ['--facts-json', '{}'])

        execv.assert_called_once_with(
            str(runtime),
            [str(runtime), str(SCRIPT.resolve()), '--facts-json', '{}'],
        )

    def test_current_python_is_not_reexecuted(self):
        current = Path(PROJECTIONS.sys.executable)
        with patch.object(PROJECTIONS, 'selected_provider_python', return_value=current), \
                patch.object(PROJECTIONS.os, 'execv') as execv:
            PROJECTIONS.reexec_for_forge_runtime(Path('/workspace'), [])

        execv.assert_not_called()

    def test_venv_reexec_is_not_skipped_for_a_shared_python_binary(self):
        runtime = Path('/workspace/mncs-forge/.venv/bin/python')
        with patch.object(PROJECTIONS, 'selected_provider_python', return_value=runtime), \
                patch.object(PROJECTIONS.sys, 'executable', '/opt/mncs-runtime/bin/python3'), \
                patch.object(Path, 'is_file', return_value=True), \
                patch.object(PROJECTIONS.os, 'execv') as execv:
            PROJECTIONS.reexec_for_forge_runtime(Path('/workspace'), [])

        execv.assert_called_once_with(
            str(runtime), [str(runtime), str(SCRIPT.resolve())],
        )

    def test_native_application_cache_defaults_inside_provider_cache(self):
        with patch.dict(os.environ, {}, clear=True):
            cache = PROJECTIONS.configure_native_application_cache(Path('/invocation/cache'))

            self.assertEqual(cache, Path('/invocation/cache/native-applications'))
            self.assertEqual(
                os.environ['MNCS_NATIVE_APPLICATION_CACHE_DIR'],
                '/invocation/cache/native-applications',
            )

    def test_explicit_native_application_cache_is_preserved(self):
        with patch.dict(os.environ, {
            'MNCS_NATIVE_APPLICATION_CACHE_DIR': '/operator/native-cache',
        }, clear=True):
            cache = PROJECTIONS.configure_native_application_cache(Path('/invocation/cache'))

            self.assertEqual(cache, Path('/operator/native-cache'))
            self.assertEqual(
                os.environ['MNCS_NATIVE_APPLICATION_CACHE_DIR'],
                '/operator/native-cache',
            )

    def test_forge_dependency_roots_default_to_available_family_siblings(self):
        with tempfile.TemporaryDirectory() as temporary:
            family = Path(temporary)
            language = family / 'mncs-language'
            stdlib = family / 'mncs-stdlib'
            language.mkdir()
            stdlib.mkdir()
            (language / 'Cargo.toml').write_text('[package]\n')
            (stdlib / 'library').mkdir()

            with patch.dict(os.environ, {}, clear=True):
                PROJECTIONS.configure_forge_dependency_roots(family)

                self.assertEqual(os.environ['MNCS_LANGUAGE_ROOT'], str(language))
                self.assertEqual(os.environ['MNCS_STDLIB_ROOT'], str(stdlib))

    def test_explicit_forge_dependency_roots_are_preserved(self):
        with patch.dict(os.environ, {
            'MNCS_LANGUAGE_ROOT': '/selected/language',
            'MNCS_STDLIB_ROOT': '/selected/stdlib',
        }, clear=True):
            PROJECTIONS.configure_forge_dependency_roots(Path('/workspace'))

            self.assertEqual(os.environ['MNCS_LANGUAGE_ROOT'], '/selected/language')
            self.assertEqual(os.environ['MNCS_STDLIB_ROOT'], '/selected/stdlib')

    def test_environment_build_cache_disappears_but_provider_artifact_survives(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache = root / 'provider-cache'
            package = root / 'forge' / 'src' / 'mncs_forge'
            package.mkdir(parents=True)
            (package / '__init__.py').write_text('')

            def invoke(family, spec, compiler, provider_cache, runtime, args):
                build = Path(os.environ['MNCS_NATIVE_APPLICATION_CACHE_DIR'])
                self.assertTrue(build.is_relative_to(runtime))
                build.mkdir()
                (build / 'forge-core.json').write_text('temporary')
                (provider_cache / 'artifact.json').write_text('retained')
                return 0

            with patch.dict(os.environ, {
                'MNCS_ENV_SESSION_ARTIFACT_DIR': str(root),
                'MNCS_PROVIDER_CACHE': str(cache),
                'MNCS_FORGE_ROOT': str(root / 'forge'),
            }, clear=True), patch.object(PROJECTIONS, 'reexec_for_forge_runtime'), patch.object(
                PROJECTIONS, 'run_projection', side_effect=invoke
            ):
                self.assertEqual(PROJECTIONS.main(['--facts-json', '{}']), 0)
            self.assertEqual(list(cache.iterdir()), [cache / 'artifact.json'])

    def test_session_drops_source_snapshots_even_on_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cache = root / 'artifacts' / 'provider-cache'
            package = root / 'forge' / 'src' / 'mncs_forge'
            package.mkdir(parents=True)
            cache.mkdir(parents=True)
            saved = cache / 'artifact.json'
            saved.write_text('retained')
            with patch.dict(os.environ, {'MNCS_ENV_SESSION_ARTIFACT_DIR': str(cache.parent)}):
                for revision in range(3):
                    (package / 'example.py').write_text(str(revision))
                    with PROJECTIONS.forge_runtime(root / 'forge', cache) as runtime:
                        self.assertEqual((runtime / 'src/mncs_forge/example.py').read_text(), str(revision))
                    self.assertFalse(runtime.exists())
                with self.assertRaisesRegex(RuntimeError, 'provider failed'):
                    with PROJECTIONS.forge_runtime(root / 'forge', cache):
                        raise RuntimeError('provider failed')
            self.assertEqual(list(cache.iterdir()), [saved])
            self.assertEqual(saved.read_text(), 'retained')

    def test_forge_runtime_uses_a_verified_content_addressed_cache_snapshot(self):
        with tempfile.TemporaryDirectory() as temporary:
            workspace = Path(temporary)
            source_package = workspace / 'forge' / 'src' / 'mncs_forge'
            source_package.mkdir(parents=True)
            (source_package / 'provider_artifacts.py').write_text('value = 1\n')
            (source_package / '__pycache__').mkdir()
            (source_package / '__pycache__' / 'provider_artifacts.pyc').write_bytes(b'ignored')

            first = PROJECTIONS.writable_forge_runtime_root(
                workspace / 'forge', workspace / 'cache',
            )
            second = PROJECTIONS.writable_forge_runtime_root(
                workspace / 'forge', workspace / 'cache',
            )

            self.assertEqual(first, second)
            self.assertEqual(
                (first / 'src' / 'mncs_forge' / 'provider_artifacts.py').read_text(),
                'value = 1\n',
            )
            self.assertFalse((first / 'src' / 'mncs_forge' / '__pycache__').exists())

            (source_package / 'provider_artifacts.py').write_text('value = 2\n')
            changed = PROJECTIONS.writable_forge_runtime_root(
                workspace / 'forge', workspace / 'cache',
            )
            self.assertNotEqual(first, changed)
            self.assertEqual(
                (changed / 'src' / 'mncs_forge' / 'provider_artifacts.py').read_text(),
                'value = 2\n',
            )

    def test_forge_runtime_rejects_symlinks_and_corrupt_cached_snapshots(self):
        with tempfile.TemporaryDirectory() as temporary:
            workspace = Path(temporary)
            source_package = workspace / 'forge' / 'src' / 'mncs_forge'
            source_package.mkdir(parents=True)
            outside = workspace / 'outside.py'
            outside.write_text('value = 1\n')
            (source_package / 'provider_artifacts.py').symlink_to(outside)

            with self.assertRaisesRegex(ValueError, 'contains a symlink'):
                PROJECTIONS.writable_forge_runtime_root(
                    workspace / 'forge', workspace / 'cache',
                )

            (source_package / 'provider_artifacts.py').unlink()
            (source_package / 'provider_artifacts.py').write_text('value = 1\n')
            cached = PROJECTIONS.writable_forge_runtime_root(
                workspace / 'forge', workspace / 'cache',
            )
            (cached / 'src' / 'mncs_forge' / 'provider_artifacts.py').write_text('tampered\n')

            with self.assertRaisesRegex(ValueError, 'failed content verification'):
                PROJECTIONS.writable_forge_runtime_root(
                    workspace / 'forge', workspace / 'cache',
                )


if __name__ == '__main__':
    unittest.main()
