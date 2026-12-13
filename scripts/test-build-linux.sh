#!/usr/bin/env bash
# Offline fixtures for packaging behavior; compiler/host probes are mocked.
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FIXTURE="$(mktemp -d "${TMPDIR:-/tmp}/lx-package-test.XXXXXX")"
trap 'rm -rf -- "$FIXTURE"' EXIT
REAL_TAR="$(command -v tar)"
export REAL_TAR
mkdir -p "$FIXTURE/repo/scripts" "$FIXTURE/repo/resources/icons" "$FIXTURE/repo/target/release" "$FIXTURE/bin"
cp "$SCRIPT_DIR/build-linux.sh" "$FIXTURE/repo/scripts/build-linux.sh"
cp "$SCRIPT_DIR/install-linux-desktop.py" "$FIXTURE/repo/scripts/install-linux-desktop.py"
printf '#!/usr/bin/env bash\nexit 0\n' > "$FIXTURE/repo/target/release/lx-music"
chmod +x "$FIXTURE/repo/target/release/lx-music"
printf 'icon' > "$FIXTURE/repo/resources/icons/fixture-icon"
printf '#!/usr/bin/env bash\nexit 0\n' > "$FIXTURE/bin/cargo"
cp "$FIXTURE/bin/cargo" "$FIXTURE/bin/pkg-config"
cat > "$FIXTURE/bin/uname" <<'EOF'
#!/usr/bin/env bash
if [[ "$1" == -s ]]; then echo Linux; else echo x86_64; fi
EOF
cat > "$FIXTURE/bin/tar" <<'EOF'
#!/usr/bin/env bash
if [[ "${FAIL_ARCHIVE:-0}" == 1 ]]; then
  printf partial > "$4"
  exit 9
fi
exec "$REAL_TAR" "$@"
EOF
chmod +x "$FIXTURE/bin/"*
export PATH="$FIXTURE/bin:$PATH"
cd "$FIXTURE/repo"
mkdir -p dist/linux/portable
printf 'private-user-data' > dist/linux/portable/config.json
bash scripts/build-linux.sh > "$FIXTURE/success.log" 2>&1
test "$(cat dist/linux/portable/config.json)" == private-user-data
if "$REAL_TAR" -tzf dist/lx-music-linux-x64.tar.gz | grep -q config.json; then
  echo 'Archive leaked portable user data' >&2; exit 1
fi
printf 'previous-archive' > dist/lx-music-linux-x64.tar.gz
if FAIL_ARCHIVE=1 bash scripts/build-linux.sh > "$FIXTURE/failure.log" 2>&1; then exit 1; fi
test "$(cat dist/lx-music-linux-x64.tar.gz)" == previous-archive
if compgen -G 'dist/.linux-*' >/dev/null; then echo 'Staging files leaked' >&2; exit 1; fi
if bash scripts/build-linux.sh dist > "$FIXTURE/root.log" 2>&1; then exit 1; fi
if bash scripts/build-linux.sh "$FIXTURE/outside" > "$FIXTURE/outside.log" 2>&1; then exit 1; fi
test ! -e "$FIXTURE/outside"
echo 'Linux packaging fixtures: 6 checks passed (mock compiler/host, real tar)'
