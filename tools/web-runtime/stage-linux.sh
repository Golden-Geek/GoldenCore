#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
    printf '%s\n' 'Usage: stage-linux.sh <CEF directory> <golden-web-helper> <new staging directory>' >&2
    exit 2
fi

cef=$(realpath -- "$1")
helper=$(realpath -- "$2")
destination=$3
required=(libcef.so chrome-sandbox chrome_100_percent.pak chrome_200_percent.pak resources.pak
          icudtl.dat v8_context_snapshot.bin locales CREDITS.html)
optional=(LICENSE.txt libEGL.so libGLESv2.so libvulkan.so.1 libvk_swiftshader.so vk_swiftshader_icd.json)

for name in "${required[@]}"; do
    if [[ ! -e "$cef/$name" ]]; then
        printf 'CEF runtime file is missing: %s\n' "$name" >&2
        exit 1
    fi
done
if [[ ! -x "$helper" || ! -f "$helper" ]]; then
    printf '%s\n' 'The Linux browser helper must be an executable file.' >&2
    exit 1
fi

mkdir -- "$destination"
install -m 755 -- "$helper" "$destination/golden-web-helper"
cp -R -- "${required[@]/#/$cef/}" "$destination/"
install -m 644 -- "$(dirname -- "${BASH_SOURCE[0]}")/CHROMIUM-KEYCODE-LICENSE" "$destination/"
for name in "${optional[@]}"; do
    if [[ -e "$cef/$name" ]]; then
        cp -L -- "$cef/$name" "$destination/"
    fi
done
chmod 755 -- "$destination/chrome-sandbox"
realpath -- "$destination/golden-web-helper"
