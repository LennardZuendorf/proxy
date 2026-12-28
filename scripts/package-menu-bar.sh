#!/usr/bin/env bash
# Build a disk image without Finder and verify the app from a read-only mount.
set -euo pipefail

verify_app() {
  local app=$1 version=$2 arch=$3
  local plist="$app/Contents/Info.plist"
  test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$plist")" = com.rproxy.menubar
  test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleDisplayName' "$plist")" = rproxy
  test "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$plist")" = "$version"
  test "$(/usr/libexec/PlistBuddy -c 'Print :LSMinimumSystemVersion' "$plist")" = 15.0
  test "$(/usr/libexec/PlistBuddy -c 'Print :LSUIElement' "$plist")" = true
  test "$(lipo -archs "$app/Contents/MacOS/rproxy-menu-bar")" = "$arch"
  codesign --verify --deep --strict --verbose "$app"
  codesign --display --verbose=2 "$app" 2>&1 | grep -Fx 'Signature=adhoc'
}

command=$1 version=$2 target=$3
case "$target" in
  aarch64-apple-darwin) arch=arm64 ;;
  x86_64-apple-darwin) arch=x86_64 ;;
  *) echo "Unsupported menu bar target: $target" >&2; exit 1 ;;
esac

case "$command" in
  verify) verify_app "$4" "$version" "$arch" ;;
  package)
    app=$4 dist=$5
    mkdir -p "$dist"
    stage=$(mktemp -d "$dist/.menu-bar.XXXXXX")
    mounted=false
    cleanup() {
      if $mounted; then
        hdiutil detach -force "$stage/mount" || return
      fi
      rm -rf "$stage"
    }
    trap cleanup EXIT
    mkdir -p "$stage/volume" "$stage/mount"
    ditto --rsrc --extattr --acl "$app" "$stage/volume/rproxy.app"
    ln -s /Applications "$stage/volume/Applications"
    hdiutil create -volname rproxy -srcfolder "$stage/volume" -format UDZO -fs HFS+ "$stage/menu-bar.dmg"
    hdiutil verify "$stage/menu-bar.dmg"
    hdiutil attach -readonly -nobrowse -mountpoint "$stage/mount" "$stage/menu-bar.dmg"
    mounted=true
    verify_app "$stage/mount/rproxy.app" "$version" "$arch"
    test "$(readlink "$stage/mount/Applications")" = /Applications
    hdiutil detach "$stage/mount" || hdiutil detach -force "$stage/mount"
    mounted=false
    mv "$stage/menu-bar.dmg" "$dist/rproxy-ui-$version-$target.dmg"
    ;;
  *) echo "Use package VERSION TARGET APP DIST or verify VERSION TARGET APP" >&2; exit 2 ;;
esac
