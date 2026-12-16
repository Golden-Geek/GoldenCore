# Color Surface native extension

Color Surface opens a Windows editor when the host accepts its D3D11 stream.
RGB sliders and three presets edit the streamed color. Closing the window keeps
the last color active until the host withdraws the stream.

The standalone package uses the published Golden control and handle-transfer
APIs and a D3D11 device on the exact DXGI adapter offered by the host. A GPU
clear renders directly into each available shared texture. The helper submits
the clear before returning the keyed mutex to the host and releases imported
textures before acknowledging stream close. It launches no child processes.
[D3D11 shared-resource flags](https://learn.microsoft.com/en-us/windows/win32/api/d3d11/ne-d3d11-d3d11_resource_misc_flag) · [Keyed mutex status codes](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgikeyedmutex-acquiresync)

From Golden on Windows x64, pass a fresh directory outside the checkout, a
[packaged author tool](../../../../../../packages/golden-extension-tool/README.md),
and the host description exported by the application.

```powershell
node crates/golden_core/engine/tests/external/color-surface/build-archive.mjs $authorDirectory $toolDirectory $hostDescription
cargo test-fast --locked -p golden_engine --features native-d3d11-streams --test extension_native_manager -- --native-d3d11-external "$authorDirectory/color-surface.golden-extension"
```

The hardware test needs an interactive Windows session and a hardware D3D11
adapter. It exercises the real Win32 controls and checks the corresponding
pixels through Golden's production host and renderer, along with process,
window and GPU allocation retirement.
