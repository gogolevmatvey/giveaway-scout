#!/usr/bin/env bash
# Check the finished archive without installing it or extracting its contents.
set -euo pipefail
[[ $# == 2 ]] || { echo "usage: $0 PACKAGE.deb WEBDRIVER_DIR" >&2; exit 64; }
deb="$1"
kit="$2"
[[ $(dpkg-deb --field "$deb" Package) == giveaway-scout-wpe ]]
[[ -x $kit/WPEWebDriver && -x $kit/scout-wpe-test ]]
version=$(<"$kit/webkit-version")
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ $(dpkg-deb --field "$deb" Version) == "$version"-* ]]

members=$(dpkg-deb --fsys-tarfile "$deb" | tar -tf -)
if grep -Ei 'webdriver|/(scout-wpe-test|MiniBrowser)(/|$)' <<<"$members" >&2; then
    echo "Development files found in the WPE runtime package" >&2
    exit 1
fi
prefix=./usr/lib/giveaway-scout
for file in wpe-reader chromium-reader wpe/lib/libWPEWebKit-2.0.so \
            wpe/libexec/wpe-webkit-2.0/{WPEWebProcess,WPENetworkProcess}; do
    grep -Fxq "$prefix/$file" <<<"$members" || { echo "Missing $file" >&2; exit 1; }
done
echo "WPE $version: runtime package and WebDriver kit verified separately"
