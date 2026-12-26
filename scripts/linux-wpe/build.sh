#!/usr/bin/env bash
# Run in a clean Ubuntu 26.04 build VM. Dependencies can be installed there with:
# xargs -a scripts/linux-wpe/build-depends.txt sudo apt-get install --no-install-recommends
# bash scripts/linux-wpe/build.sh /path/to/output
# In the test VM, install the resulting DEB, then from src/GiveawayScout.Desktop:
# SCOUT_WPE_WEBDRIVER_DIR=/path/to/output/webdriver pnpm test:fanatical
# Keep the WPE package on its own security update cadence. Do not fetch a
# floating release or replace an existing version with different bytes.
set -euo pipefail
umask 022
[[ $# == 1 ]] || { echo "usage: $0 OUTPUT" >&2; exit 64; }
here="$(cd "$(dirname "$0")" && pwd -P)"
mkdir -p "$1"
out="$(cd "$1" && pwd -P)"
version=2.54.6
sha256=4f13364740c9fb2d406fb838f5d0369cfc7e9e8037fee5f42b3c7283ac36ffcb
revision=2
package=giveaway-scout-wpe
arch=$(dpkg --print-architecture)
[[ $arch == amd64 || $arch == arm64 ]] || { echo "unsupported architecture $arch" >&2; exit 1; }
file="$out/${package}_${version}-${revision}_${arch}.deb"
[[ ! -e $file ]] || { echo "$file exists" >&2; exit 1; }
kit="$out/webdriver"
[[ ! -e $kit && ! -L $kit ]] || { echo "$kit exists" >&2; exit 1; }
prefix=/usr/lib/giveaway-scout/wpe
source_url="https://wpewebkit.org/releases/wpewebkit-$version.tar.xz"
# Use ext4, not a Windows-mounted directory, for WebKit's generated symlinks.
cache="${WPE_BUILD_ROOT:-${XDG_CACHE_HOME:-$HOME/.cache}/giveaway-scout/wpe-$version-$arch}"
mkdir -p "$cache"
cd "$cache"
archive="wpewebkit-$version.tar.xz"
if [[ ! -e $archive ]]; then
    curl -fsS --proto '=https' --retry 2 --max-time 300 "$source_url" -o "$archive.part"
    echo "$sha256  $archive.part" | sha256sum --check
    mv -- "$archive.part" "$archive"
fi
echo "$sha256  $archive" | sha256sum --check
if [[ ! -f .extracted-$sha256 ]]; then
    tar --no-same-owner -xf "$archive"
    touch ".extracted-$sha256"
fi
src="$PWD/wpewebkit-$version"
build="$PWD/build"
cmake -S "$src" -B "$build" -G Ninja \
    -DPORT=WPE -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$prefix" \
    -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_INSTALL_RPATH="$prefix/lib" \
    -DENABLE_WPE_PLATFORM=ON -DENABLE_WPE_PLATFORM_HEADLESS=ON \
    -DENABLE_WPE_PLATFORM_WAYLAND=OFF -DENABLE_WPE_PLATFORM_DRM=OFF \
    -DENABLE_WPE_LEGACY_API=OFF -DENABLE_WPE_1_1_API=OFF \
    -DENABLE_BUBBLEWRAP_SANDBOX=ON -DENABLE_DOCUMENTATION=OFF \
    -DENABLE_INTROSPECTION=OFF -DENABLE_WEBDRIVER=ON -DENABLE_MINIBROWSER=OFF \
    -DENABLE_GAMEPAD=OFF -DENABLE_SPEECH_SYNTHESIS=OFF \
    -DENABLE_VIDEO=OFF -DENABLE_WEB_AUDIO=OFF -DUSE_GSTREAMER=OFF \
    -DENABLE_SPELLCHECK=OFF -DUSE_ATK=OFF -DUSE_LIBHYPHEN=OFF \
    -DUSE_VULKAN=OFF -DUSE_JPEGXL=OFF -DUSE_LIBBACKTRACE=OFF \
    -DUSE_SYSPROF_CAPTURE=OFF -DENABLE_UNIFIED_BUILDS=OFF
grep -qx 'ENABLE_BUBBLEWRAP_SANDBOX:BOOL=ON' "$build/CMakeCache.txt"
grep -qx 'ENABLE_WPE_PLATFORM_HEADLESS:BOOL=ON' "$build/CMakeCache.txt"
grep -qx 'ENABLE_WEBDRIVER:BOOL=ON' "$build/CMakeCache.txt"
if [[ ${WPE_CONFIGURE_ONLY:-0} == 1 ]]; then exit 0; fi

cmake --build "$build" --parallel "${WPE_JOBS:-2}"
# Already inside the cache. DESTDIR must be absolute even with a relative WPE_BUILD_ROOT.
stage=$(mktemp -d "$PWD/pkg.XXXXXXXX")
cd "$stage"
pkg="$stage/debian/$package"
DESTDIR="$pkg" cmake --install "$build" --strip
private="$pkg$prefix"
# Remove the server from the generated install tree before inspecting DEB
# dependencies. The development kit uses the installed package's WebKit.
mkdir "$stage/webdriver"
mv -- "$private/bin/WPEWebDriver" "$stage/webdriver/"
printf '%s\n' "$version" > "$stage/webdriver/webkit-version"
# Use the staged headers for this exact release, while embedding only the
# final private library path. No dependency on an installed libwpewebkit.
flags=$(pkg-config --cflags --libs glib-2.0 gio-2.0 libsoup-3.0)
build_view() {
    cc -O2 -std=c17 -Wall -Wextra -Werror -Wno-unused-parameter -fPIE -pie \
        -fstack-protector-strong -D_FORTIFY_SOURCE=3 -Wl,-z,relro,-z,now \
        -I"$private/include/wpe-webkit-2.0" -I"$private/include/wpe-webkit-2.0/wpe-platform" \
        "$here/$1.c" -L"$private/lib" -Wl,-rpath,"$prefix/lib" \
        -lWPEWebKit-2.0 $flags -o "$2"
}
build_view wpe-reader "$pkg/usr/lib/giveaway-scout/wpe-reader"
build_view webdriver-host "$stage/webdriver/scout-wpe-test"
install -m 755 "$here/chromium-reader.py" "$pkg/usr/lib/giveaway-scout/chromium-reader"
# Exclude only SDK material produced by this invocation.
for dir in "$private/include" "$private/lib/pkgconfig"; do
    if [[ -d $dir && ! -L $dir ]]; then find "$dir" -depth -delete; fi
done
mkdir -p "$pkg/DEBIAN" "$pkg/usr/share/doc/$package"
cat > debian/control <<CONTROL
Source: $package
Section: net
Priority: optional
Maintainer: Giveaway Scout contributors <noreply@github.com>

Package: $package
Architecture: any
Description: Optional headless WPE WebKit for Giveaway Scout
CONTROL
# Resolve dependencies against the actual build, including the private web and
# network processes. Do not depend on a system WebKitGTK or on GTK itself.
soname=$(readelf -d "$private/lib/libWPEWebKit-2.0.so" | sed -n 's/.*SONAME.*\[\(.*\)\].*/\1/p')
[[ $soname == libWPEWebKit-2.0.so.* ]]
echo "libWPEWebKit-2.0 ${soname##*.so.} $package" > debian/shlibs.local
programs=()
while IFS= read -r -d '' exe; do
    if readelf -h "$exe" >/dev/null 2>&1; then programs+=("-e$exe"); fi
done < <(find "$pkg/usr/lib" -type f \( -perm /111 -o -name '*.so*' \) -print0)
(( ${#programs[@]} >= 4 ))
depends=$(dpkg-shlibdeps -O -x"$package" -S"$pkg" -l"$private/lib" "${programs[@]}" | sed -n 's/^shlibs:Depends=//p')
[[ -n $depends ]]
cat > "$pkg/DEBIAN/control" <<CONTROL
Package: $package
Version: $version-$revision
Architecture: $arch
Section: net
Priority: optional
Maintainer: Giveaway Scout contributors <noreply@github.com>
Depends: $depends, bubblewrap, xdg-dbus-proxy, ca-certificates, glib-networking, shared-mime-info, fonts-dejavu-core, libgl1-mesa-dri, python3
Description: Optional headless browser for Giveaway Scout
 Isolated checks of Fanatical and the extended Epic Games catalogue.
CONTROL
doc="$pkg/usr/share/doc/$package"
# Keep the upstream notices and the precise source/build recipe available.
cp "$here/build.sh" "$here/build-depends.txt" "$here/wpe-reader.c" "$doc/"
(
    cd "$src"
    find . -type f \( -iname 'license*' -o -iname 'copying*' -o -iname 'notice*' \) \
        -print0 | LC_ALL=C sort -z | tar --null -T - -cJf "$doc/upstream-notices.tar.xz"
)
cat > "$doc/copyright" <<NOTICE
Giveaway Scout helper: MIT. See the accompanying Scout LICENSE.
WPE WebKit is dynamically linked and distributed under the upstream licenses,
including LGPL and BSD. See upstream-notices.tar.xz and the source archive.
Source: $source_url
SHA-256: $sha256
Rebuild instructions and unmodified source version are in build.sh.
NOTICE
cp "$here/../../LICENSE" "$doc/LICENSE"
dpkg-deb --root-owner-group -Zxz --build "$pkg" "$file"
dpkg-deb --info "$file"
bash "$here/check-package.sh" "$file" "$stage/webdriver"
mkdir "$kit"
cp -a "$stage/webdriver/." "$kit/"
sha256sum "$file"
