#!/usr/bin/env python3
"""Register an extracted LX Music package in this user's application menu."""
from pathlib import Path
import os
import shutil
import subprocess

APP_ID = 'org.lxmusic.gtk'


def desktop_exec(path):
    # Desktop Entry Exec quoting is not shell quoting. Also escape literal %.
    value = str(path).replace('%', '%%')
    for char in (chr(92), chr(34), chr(36), chr(96)):
        value = value.replace(char, chr(92) + char)
    return '"' + value.replace('\\', '\\\\') + '"'


def install(package, data_home):
    package = package.resolve()
    binary = package / 'lx-music'
    icons = package / 'share/icons/hicolor'
    if not binary.is_file() or not icons.is_dir():
        raise SystemExit('Run this script from the extracted Linux package; missing binary or icons.')
    if any(char in str(package) for char in ('\n', '\r')):
        raise SystemExit('Package path must not contain line breaks.')
    for source in icons.glob('*/apps/' + APP_ID + '.*'):
        dest = data_home / 'icons/hicolor' / source.relative_to(icons)
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, dest)
    applications = data_home / 'applications'
    applications.mkdir(parents=True, exist_ok=True)
    launcher = applications / (APP_ID + '.desktop')
    launcher.write_text(
        '[Desktop Entry]\nType=Application\nName=LX Music\n'
        'Comment=Music, radio and local library\n'
        f'Exec={desktop_exec(binary)}\nIcon={APP_ID}\nTerminal=false\n'
        f'Categories=AudioVideo;Audio;Player;\nStartupWMClass={APP_ID}\n', encoding='utf-8')
    for command, argument in [('gtk-update-icon-cache', data_home / 'icons/hicolor'),
                              ('update-desktop-database', applications)]:
        if shutil.which(command):
            subprocess.run([command, '-q', '-f', '-t', str(argument)] if command == 'gtk-update-icon-cache'
                           else [command, str(argument)], check=False)
    print(f'Installed application-menu entry: {launcher}')
    print('Keep the extracted package at this location; rerun after moving it.')
    return launcher


if __name__ == '__main__':
    if os.name != 'posix':
        raise SystemExit('This registration script is for Linux.')
    install(Path(__file__).resolve().parent,
            Path(os.environ.get('XDG_DATA_HOME', str(Path.home() / '.local/share'))))
