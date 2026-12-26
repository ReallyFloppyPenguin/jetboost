#!/usr/bin/env bash
# Builds Jetboost and packages it for the OS this runs on. Output goes to dist/.
#   Linux:   Jetboost-<v>-linux-x64.tar.gz, Jetboost-<v>-linux-x64.AppImage, jetboost_<v>_amd64.deb
#   macOS:   Jetboost-<v>-macos-universal.dmg, Jetboost-<v>-macos-universal.zip  (Apple silicon + Intel)
#   Windows: Jetboost-<v>-windows-x64-setup.exe, Jetboost-<v>-windows-x64.zip
# Used by .github/workflows/release.yml; runs locally too.
# Linux needs libwebkit2gtk-4.1-dev, for the browser.
set -euo pipefail
cd "$(dirname "$0")/.."

V=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
P=packaging
rm -rf dist && mkdir -p dist
work=$(mktemp -d)
echo "Packaging Jetboost $V for ${RUNNER_OS:-$(uname -s)}"

case "$(uname -s)" in
Linux)
  cargo build --release --locked --workspace
  B=target/release/jetboost
  W=target/release/jetboost-browser

  # plain archive
  d=$work/jetboost-$V
  mkdir -p "$d"
  cp $B $W README.md LICENSE $P/jetboost.desktop "$d/"
  cp $P/icon-256.png "$d/jetboost.png"
  tar -C "$work" -czf dist/Jetboost-$V-linux-x64.tar.gz jetboost-$V

  # .deb
  r=$work/deb
  install -Dm755 $B $r/usr/bin/jetboost
  install -Dm755 $W $r/usr/bin/jetboost-browser
  install -Dm644 $P/jetboost.desktop $r/usr/share/applications/io.github.reallyfloppypenguin.jetboost.desktop
  install -Dm644 $P/icon-256.png $r/usr/share/icons/hicolor/256x256/apps/jetboost.png
  install -Dm644 $P/icon.png $r/usr/share/icons/hicolor/1024x1024/apps/jetboost.png
  install -Dm644 LICENSE $r/usr/share/doc/jetboost/copyright
  mkdir -p $r/DEBIAN
  cat > $r/DEBIAN/control <<EOF
Package: jetboost
Version: $V
Section: devel
Priority: optional
Architecture: amd64
Depends: libc6 (>= 2.35), git, libgl1, libxkbcommon0, libxkbcommon-x11-0
Recommends: libwebkit2gtk-4.1-0, libxcursor1, libxrandr2, libxi6, libwayland-client0
Suggests: gh
Installed-Size: $(du -kc $B $W | tail -1 | cut -f1)
Maintainer: ReallyFloppyPenguin <72353581+ReallyFloppyPenguin@users.noreply.github.com>
Homepage: https://github.com/ReallyFloppyPenguin/jetboost
Description: Agent Development Environment for AI coding agents
 Run Claude Code, Codex, Gemini CLI and other coding agents side by side,
 each in its own git worktree, with notifications, a board view, and a head
 agent that keeps the others working.
EOF
  dpkg-deb --build --root-owner-group $r dist/jetboost_${V}_amd64.deb

  # AppImage
  a=$work/AppDir
  install -Dm755 $B $a/usr/bin/jetboost
  install -Dm755 $W $a/usr/bin/jetboost-browser
  cp $P/jetboost.desktop $a/jetboost.desktop
  cp $P/icon-256.png $a/jetboost.png
  cp $P/icon-256.png $a/.DirIcon
  printf '#!/bin/sh\nexec "$(dirname "$(readlink -f "$0")")/usr/bin/jetboost" "$@"\n' > $a/AppRun
  chmod +x $a/AppRun
  tool=$work/appimagetool
  curl -fsSL -o $tool https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
  chmod +x $tool
  ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 $tool --no-appstream $a dist/Jetboost-$V-linux-x64.AppImage
  ;;

Darwin)
  rustup target add aarch64-apple-darwin x86_64-apple-darwin >/dev/null
  export MACOSX_DEPLOYMENT_TARGET=11.0
  cargo build --release --locked --workspace --target aarch64-apple-darwin
  cargo build --release --locked --workspace --target x86_64-apple-darwin
  app=$work/Jetboost.app
  mkdir -p $app/Contents/MacOS $app/Contents/Resources
  for b in jetboost jetboost-browser; do
    lipo -create -output $app/Contents/MacOS/$b target/aarch64-apple-darwin/release/$b target/x86_64-apple-darwin/release/$b
  done
  sed "s/@VERSION@/$V/g" $P/Info.plist > $app/Contents/Info.plist

  set=$work/jetboost.iconset
  mkdir -p $set
  for s in 16 32 128 256 512; do
    sips -z $s $s $P/icon.png --out $set/icon_${s}x${s}.png >/dev/null
    sips -z $((s * 2)) $((s * 2)) $P/icon.png --out $set/icon_${s}x${s}@2x.png >/dev/null
  done
  iconutil -c icns $set -o $app/Contents/Resources/jetboost.icns

  # ad-hoc signature: required to run on Apple silicon (not notarized)
  codesign --force --deep --sign - $app

  ditto -c -k --keepParent $app dist/Jetboost-$V-macos-universal.zip
  stage=$work/dmg
  mkdir -p $stage
  cp -R $app $stage/
  ln -s /Applications $stage/Applications
  hdiutil create -volname Jetboost -srcfolder $stage -ov -format UDZO dist/Jetboost-$V-macos-universal.dmg
  ;;

MINGW* | MSYS* | CYGWIN*)
  cargo build --release --locked --workspace
  B=target/release/jetboost.exe
  W=target/release/jetboost-browser.exe

  d=$work/Jetboost-$V
  mkdir -p "$d"
  cp $B $W README.md LICENSE "$d/"
  (cd "$work" && 7z a -tzip -bso0 "$OLDPWD/dist/Jetboost-$V-windows-x64.zip" "Jetboost-$V")

  iscc=$(command -v iscc || echo "/c/Program Files (x86)/Inno Setup 6/ISCC.exe")
  "$iscc" //Q //DAppVersion=$V "//DSourceExe=$(cygpath -w "$PWD/$B")" "//DBrowserExe=$(cygpath -w "$PWD/$W")" "//DOutDir=$(cygpath -w "$PWD/dist")" $P/jetboost.iss
  ;;
esac

ls -la dist
if [ -n "${GITHUB_OUTPUT:-}" ]; then
  echo "version=$V" >> "$GITHUB_OUTPUT"
fi
