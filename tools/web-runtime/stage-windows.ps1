param(
    [Parameter(Mandatory)][string] $CefDirectory,
    [Parameter(Mandatory)][string] $HelperLibrary,
    [Parameter(Mandatory)][string] $Destination
)

$ErrorActionPreference = 'Stop'
$sdk = (Resolve-Path -LiteralPath $CefDirectory).Path
$helper = (Resolve-Path -LiteralPath $HelperLibrary).Path
$required = @(
    'bootstrapc.exe', 'libcef.dll', 'chrome_elf.dll',
    'chrome_100_percent.pak', 'chrome_200_percent.pak', 'resources.pak',
    'icudtl.dat', 'v8_context_snapshot.bin', 'CREDITS.html', 'locales'
)
$optional = @(
    'd3dcompiler_47.dll', 'dxcompiler.dll', 'dxil.dll', 'vulkan-1.dll',
    'vk_swiftshader.dll', 'vk_swiftshader_icd.json', 'libEGL.dll', 'libGLESv2.dll'
)
foreach ($name in $required) {
    if (-not (Test-Path -LiteralPath (Join-Path $sdk $name))) {
        throw "CEF runtime file is missing: $name"
    }
}
if (Test-Path -LiteralPath $Destination) {
    throw 'Choose a new staging directory.'
}
$output = (New-Item -ItemType Directory -Path $Destination).FullName
foreach ($name in $required + $optional) {
    $source = Join-Path $sdk $name
    if ($name -ne 'bootstrapc.exe' -and (Test-Path -LiteralPath $source)) {
        Copy-Item -LiteralPath $source -Destination $output -Recurse
    }
}
Copy-Item -LiteralPath (Join-Path $sdk 'bootstrapc.exe') -Destination (Join-Path $output 'golden_web_runtime.exe')
Copy-Item -LiteralPath $helper -Destination (Join-Path $output 'golden_web_runtime.dll')
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'CHROMIUM-KEYCODE-LICENSE') -Destination $output
Join-Path $output 'golden_web_runtime.exe'
