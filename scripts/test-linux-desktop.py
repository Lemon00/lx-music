"""Verify desktop registration in a fixture, without changing user settings."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location('installer', Path(__file__).with_name('install-linux-desktop.py'))
INSTALLER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(INSTALLER)


class DesktopRegistrationTests(unittest.TestCase):
    def test_install_registers_absolute_executable_and_only_app_icons(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            package = root / 'LX Music % special'
            icons = package / 'share/icons/hicolor/32x32/apps'
            icons.mkdir(parents=True)
            (package / 'lx-music').write_bytes(b'fixture executable')
            (icons / 'org.lxmusic.gtk.png').write_bytes(b'fixture icon')
            (icons / 'other.png').write_bytes(b'other application')
            data = root / 'user data'
            with patch.object(INSTALLER.shutil, 'which', return_value=None):
                launcher = INSTALLER.install(package, data)
            text = launcher.read_text(encoding='utf-8')
            self.assertIn('Exec=' + INSTALLER.desktop_exec((package / 'lx-music').resolve()), text)
            self.assertIn('Icon=org.lxmusic.gtk', text)
            self.assertIn('%% special', text)
            installed = data / 'icons/hicolor/32x32/apps'
            self.assertEqual((installed / 'org.lxmusic.gtk.png').read_bytes(), b'fixture icon')
            self.assertFalse((installed / 'other.png').exists())

    def test_exec_escapes_desktop_metacharacters(self):
        value = INSTALLER.desktop_exec(Path('/opt/LX "quoted" $music%/lx-music'))
        self.assertTrue(value.startswith('"') and value.endswith('"'))
        self.assertIn(chr(92) * 2 + '"', value)
        self.assertIn(chr(92) * 2 + '$', value)
        self.assertIn('%%', value)


if __name__ == '__main__':
    unittest.main()
