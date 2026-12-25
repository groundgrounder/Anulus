#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)"
dist="$root/build/linux/dist"
app_id=io.github.groundgrounder.Anulus
name=anulus-linux
version=''
nix=0 tarball=0 deb=0 rpm=0 validate_only=0 smoke_installed=0
deb_depends='libgtk-4-1 (>= 4.16), libadwaita-1-0 (>= 1.6), librsvg2-common, gsettings-desktop-schemas, adwaita-icon-theme, hicolor-icon-theme, git'
deb_recommends='webp-pixbuf-loader, fonts-noto-core'
rpm_requires='gtk4 >= 4.16, libadwaita >= 1.6, librsvg2, gsettings-desktop-schemas, adwaita-icon-theme, hicolor-icon-theme, git'
rpm_recommends='webp-pixbuf-loader, google-noto-sans-fonts'

usage() {
  cat <<'HELP'
Usage: package-linux.sh [--version X.Y.Z] [--nix]
                        [--tarball] [--deb] [--rpm] [--all] [--validate-only]
       package-linux.sh --smoke-installed
       package-linux.sh --help
The default format is --tarball. Use --validate-only to print the selected outputs.
HELP
}

invalid() {
  printf '%s\n' "$1" >&2
  usage >&2
  exit 2
}

smoke() (
  local file binary libraries
  for file in /usr/bin/anulus /usr/bin/anulus-gtk; do
    test -x "$file"
  done
  for file in /usr/share/anulus/skills/level2-core/SKILL.md /usr/share/anulus/manifest.yaml \
    /usr/share/anulus/roles/level1.md /usr/share/anulus/protocol.md \
    "/usr/share/licenses/$name/LICENSE" "/usr/share/applications/$app_id.desktop" \
    "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"; do
    test -s "$file"
  done

  for binary in /usr/bin/anulus /usr/bin/anulus-gtk; do
    libraries="$(ldd "$binary")"
    printf '%s\n' "$libraries"
    if grep -Ei 'not found|/nix/store|webkit|javascriptcore' <<< "$libraries"; then
      printf 'Unexpected shared library for %s\n' "$binary" >&2
      return 1
    fi
    if grep -aEq '/home/|/Users/|/root/|/github/' "$binary"; then
      printf 'Local path found in %s\n' "$binary" >&2
      return 1
    fi
  done
  grep -F 'libgtk-4.so' <<< "$libraries" >/dev/null
  grep -F 'libadwaita-1.so' <<< "$libraries" >/dev/null

  sandbox="$(mktemp -d)"
  trap 'rm -rf -- "$sandbox"' EXIT
  unset ANULUS_CLI ANULUS_CONFIG ANULUS_SKILLS ANULUS_TEST_DATA_DIRS
  export HOME="$sandbox/home"
  mkdir -p "$HOME" "$sandbox/workspace"
  cat > "$sandbox/config.toml" <<'TOML'
[level1]
id = "smoke"
path = "workspace"
TOML
  /usr/bin/anulus --help
  /usr/bin/anulus check-config "$sandbox/config.toml"
  /usr/bin/anulus stats "$sandbox/config.toml" --format json > "$sandbox/stats.json"
  python3 -B -m json.tool "$sandbox/stats.json" >/dev/null
  bash "$root/tools/test-linux.sh" --exec bash -s -- "$sandbox/config.toml" "$sandbox/gtk.log" <<'BASH'
set -euo pipefail
log="$2"
/usr/bin/anulus-gtk --config "$1" > "$log" 2>&1 &
pid=$!
cleanup() {
  kill -TERM "$pid" 2>/dev/null || true
  wait "$pid" 2>/dev/null || true
  cat "$log"
}
trap cleanup EXIT

window=''
for ((attempt = 0; attempt <= 12; attempt++)); do
  kill -0 "$pid"
  if command -v xdotool >/dev/null && xdotool search --onlyvisible --pid "$pid" >/dev/null 2>&1; then
    window=visible
    break
  fi
  if (( attempt < 12 )); then sleep 0.25; fi
done
kill -0 "$pid"
kill -TERM "$pid"
status=0
wait "$pid" || status=$?
trap - EXIT
cat "$log"
(( status == 0 || status == 143 ))
if grep -Eq 'Gtk-WARNING|Gtk-CRITICAL|Adwaita-WARNING|Adwaita-CRITICAL|GLib-CRITICAL|GLib-GObject-CRITICAL|Gdk-CRITICAL|Pango-CRITICAL' "$log"; then
  exit 1
fi
printf 'GTK smoke passed (%s)\n' "${window:-alive after 3 seconds}"
BASH
)

if [[ "${1:-}" == --smoke-installed && $# == 1 ]]; then
  smoke
  exit 0
fi

while (( $# )); do
  case "$1" in
    --version)
      [[ -n "${2:-}" && "$2" != -* ]] || invalid 'Missing version'
      version="$2"; shift 2 ;;
    --nix) nix=1; shift ;;
    --tarball) tarball=1; shift ;;
    --deb) deb=1; shift ;;
    --rpm) rpm=1; shift ;;
    --all) tarball=1; deb=1; rpm=1; shift ;;
    --validate-only) validate_only=1; shift ;;
    --help|-h) usage; exit 0 ;;
    *) invalid "Unknown argument: $1" ;;
  esac
done

if [[ -z "$version" ]]; then
  version="$(python3 -B -c 'import sys, tomllib; print(tomllib.load(open(sys.argv[1], "rb"))["workspace"]["package"]["version"])' "$root/Cargo.toml")"
fi
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || invalid 'Expected a version of the form X.Y.Z'
if (( !tarball && !deb && !rpm )); then tarball=1; fi

gui_prefix="$name-$version-x86_64-linux"
cli_prefix="anulus-cli-$version-x86_64-linux"
deb_file="${name}_${version}_amd64.deb"
rpm_file="$name-$version-1.x86_64.rpm"
if (( validate_only )); then
  if (( tarball )); then printf '%s.tar.gz\n' "$gui_prefix" "$cli_prefix"; fi
  if (( deb )); then printf '%s\n' "$deb_file"; fi
  if (( rpm )); then printf '%s\n' "$rpm_file"; fi
  exit 0
fi

build_flags=()
if (( nix )); then build_flags+=(--nix); fi
bash "$root/tools/build-linux.sh" "${build_flags[@]}"
mkdir -p "$dist"
staging="$(mktemp -d "$dist/.anulus-packages.XXXXXX")"
trap 'rm -rf -- "$staging"' EXIT
gui="$staging/$gui_prefix"
cli="$staging/$cli_prefix"
mkdir -p "$gui/share/anulus"

for binary in anulus anulus-gtk; do
  install -Dm755 "$root/build/linux/bin/$binary" "$gui/bin/$binary"
done
cp -R "$root/workflow/skills" "$gui/share/anulus/skills"
cp -R "$root/workflow/roles" "$gui/share/anulus/roles"
install -m644 "$root/workflow/manifest.yaml" "$gui/share/anulus/manifest.yaml"
install -m644 "$root/workflow/protocol.md" "$gui/share/anulus/protocol.md"
install -Dm644 "$root/LICENSE" "$gui/share/licenses/$name/LICENSE"
install -Dm644 "$root/data/$app_id.desktop" "$gui/share/applications/$app_id.desktop"
icon="share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 "$root/data/${icon#share/}" "$gui/$icon"

artifacts=()
if (( tarball )); then
  mkdir -p "$cli/share"
  install -Dm755 "$gui/bin/anulus" "$cli/bin/anulus"
  cp -R "$gui/share/anulus" "$cli/share/anulus"
  install -m644 "$root/LICENSE" "$cli/LICENSE"
  for prefix in "$gui_prefix" "$cli_prefix"; do
    tar --owner=0 --group=0 -czf "$staging/$prefix.tar.gz" -C "$staging" "$prefix"
    artifacts+=("$prefix.tar.gz")
  done
fi

if (( deb )); then
  deb_root="$staging/deb"
  mkdir -p "$deb_root/DEBIAN" "$deb_root/usr"
  cp -R "$gui/." "$deb_root/usr/"
  cat > "$deb_root/DEBIAN/control" <<CONTROL
Package: $name
Version: $version
Architecture: amd64
Maintainer: Anulus contributors
Section: devel
Priority: optional
Depends: $deb_depends
Recommends: $deb_recommends
Homepage: https://github.com/groundgrounder/Anulus
Description: Layered multi-agent governance workspace
 Anulus desktop application and command-line interface.
CONTROL
  dpkg-deb --root-owner-group --build "$deb_root" "$staging/$deb_file"
  artifacts+=("$deb_file")
fi

if (( rpm )); then
  rpm_top="$staging/rpm"
  mkdir -p "$rpm_top/SOURCES"
  tar -czf "$rpm_top/SOURCES/payload.tar.gz" -C "$gui" .
  cat > "$rpm_top/anulus.spec" <<SPEC
%global debug_package %{nil}
%global _build_id_links none
Name: $name
Version: $version
Release: 1
Summary: Layered multi-agent governance workspace
License: AGPL-3.0-only
URL: https://github.com/groundgrounder/Anulus
BuildArch: x86_64
Requires: $rpm_requires
Recommends: $rpm_recommends
Source0: payload.tar.gz

%description
Anulus desktop application and command-line interface.

%install
mkdir -p "%{buildroot}%{_prefix}"
tar -xzf "%{SOURCE0}" -C "%{buildroot}%{_prefix}"

%files
%{_bindir}/anulus
%{_bindir}/anulus-gtk
%{_datadir}/anulus
%{_datadir}/applications/$app_id.desktop
%{_datadir}/icons/hicolor/scalable/apps/$app_id.svg
%dir %{_datadir}/licenses/$name
%license %{_datadir}/licenses/$name/LICENSE
SPEC
  rpmbuild -bb --define "_topdir $rpm_top" "$rpm_top/anulus.spec"
  mv -- "$rpm_top/RPMS/x86_64/$rpm_file" "$staging/"
  artifacts+=("$rpm_file")
fi

for artifact in "${artifacts[@]}"; do
  test -s "$staging/$artifact"
  mv -fT -- "$staging/$artifact" "$dist/$artifact"
  printf 'Packaged %s\n' "$dist/$artifact"
done
