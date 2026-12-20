import importlib.util
import os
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


if __name__ == '__main__':
    unittest.main()
