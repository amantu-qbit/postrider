#!/bin/bash
# Installs what is in ./files as a user would, starts it, and removes it again. For release.yml, on a machine that is
# thrown away afterwards.
set -euo pipefail

version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
scratch=$(mktemp -d)
export POSTRIDER_LOG=info

is_version() { # <what> <command…>
  local what=$1 says
  shift
  says=$("$@" --version)
  echo "$what: $says"
  [ "$says" = "Postrider $version" ]
}

# Start it with an empty folder, and see that a window comes up and stays.
starts() { # <what> <command…>
  local what=$1 log=$scratch/log pid seen=
  shift
  "$@" --data-dir "$scratch/data" >"$log" 2>&1 &
  pid=$!
  for _ in $(seq 60); do
    sleep 1
    kill -0 "$pid" 2>/dev/null || break
    if xdotool search --onlyvisible --name Postrider >/dev/null 2>&1; then
      seen=1
      break
    fi
  done
  sleep 5
  if [ -z "$seen" ] || ! kill -0 "$pid" 2>/dev/null; then
    echo "::error::$what does not start"
    cat "$log"
    return 1
  fi
  echo "$what has started"
  kill "$pid"
  wait "$pid" || true
  rm -rf "$scratch/data"
}

linux() {
  sudo apt-get update -q
  sudo apt-get install -y -q ./files/*.deb
  is_version "The Debian package" postrider
  desktop-file-validate /usr/share/applications/Postrider.desktop
  starts "The Debian package" postrider
  sudo apt-get remove -y -q postrider
  if command -v postrider; then
    echo "::error::The Debian package does not go away"
    return 1
  fi

  chmod +x files/*.AppImage
  # Without FUSE, which not every system has.
  export APPIMAGE_EXTRACT_AND_RUN=1
  is_version "The AppImage" ./files/*.AppImage
  starts "The AppImage" ./files/*.AppImage

  docker run --rm -v "$PWD/files:/files:ro" fedora:latest \
    sh -c 'dnf install -y -q /files/*.rpm >/dev/null && postrider --version' >"$scratch/fedora"
  echo "The RPM package on Fedora: $(cat "$scratch/fedora")"
  grep -qx "Postrider $version" "$scratch/fedora"
}

macos() {
  local app=/Applications/Postrider.app pid
  hdiutil attach -nobrowse -mountpoint "$scratch/disk" files/*.dmg
  cp -R "$scratch/disk/Postrider.app" /Applications/
  hdiutil detach "$scratch/disk"
  codesign --verify --deep --strict --verbose=2 "$app"
  lipo "$app/Contents/MacOS/postrider" -verify_arch x86_64 arm64
  is_version "The program for macOS" "$app/Contents/MacOS/postrider"
  "$app/Contents/MacOS/postrider" --data-dir "$scratch/data" >"$scratch/log" 2>&1 &
  pid=$!
  sleep 25
  if ! kill -0 "$pid" 2>/dev/null; then
    echo "::error::The program for macOS does not start"
    cat "$scratch/log"
    return 1
  fi
  screencapture -x "$scratch/screen.png" || true
  echo "The program for macOS has started"
  kill "$pid"
  rm -rf "$app"
}

case "${1:-$(uname)}" in
  Linux)
    sudo apt-get update -q
    sudo apt-get install -y -q --no-install-recommends xvfb openbox xdotool dbus-x11 desktop-file-utils
    exec xvfb-run -a dbus-run-session -- "$0" with-screen
    ;;
  with-screen)
    openbox &
    linux
    ;;
  Darwin) macos ;;
esac
