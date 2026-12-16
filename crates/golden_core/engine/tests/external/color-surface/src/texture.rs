use std::{
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
};

use golden_extensions::native_helper::NativeD3d11Stream;
use windows::{
    Win32::{
        Foundation::{HANDLE, HMODULE, LUID, WAIT_TIMEOUT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0},
            Direct3D11::*,
            Dxgi::{
                Common::DXGI_FORMAT_B8G8R8A8_UNORM, CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4, IDXGIKeyedMutex,
            },
        },
    },
    core::{Error as WinError, Interface},
};

pub struct ImportedSlots {
    slots: Vec<(ID3D11RenderTargetView, IDXGIKeyedMutex)>,
    context: ID3D11DeviceContext,
    _device: ID3D11Device,
}

impl ImportedSlots {
    pub fn open(target: NativeD3d11Stream, handles: Vec<OwnedHandle>) -> io::Result<Self> {
        // SAFETY: the factory enumerates the exact adapter identifier from the accepted offer.
        let factory: IDXGIFactory4 = unsafe { CreateDXGIFactory1() }.map_err(io::Error::other)?;
        let adapter: IDXGIAdapter1 = unsafe {
            factory.EnumAdapterByLuid(LUID {
                LowPart: target.adapter_low,
                HighPart: target.adapter_high,
            })
        }
        .map_err(io::Error::other)?;
        let mut device = None;
        let mut context = None;
        // SAFETY: the selected adapter is retained and both destinations are initialized for creation.
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(io::Error::other)?;
        let device = device.ok_or_else(|| io::Error::other("no D3D11 device on the offered adapter"))?;
        let context = context.ok_or_else(|| io::Error::other("no immediate D3D11 context"))?;
        let importer: ID3D11Device1 = device.cast().map_err(io::Error::other)?;
        let slots = handles
            .into_iter()
            .map(|handle| {
                // SAFETY: the duplicate was received from the native host and is owned until import returns.
                let texture: ID3D11Texture2D = unsafe { importer.OpenSharedResource1(HANDLE(handle.as_raw_handle())) }
                    .map_err(io::Error::other)?;
                let mut description = D3D11_TEXTURE2D_DESC::default();
                // SAFETY: the live imported texture initializes its descriptor.
                unsafe { texture.GetDesc(&mut description) };
                let required = (D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX).0 as u32;
                if description.Width != target.width
                    || description.Height != target.height
                    || description.Format != DXGI_FORMAT_B8G8R8A8_UNORM
                    || description.Usage != D3D11_USAGE_DEFAULT
                    || description.MipLevels != 1
                    || description.ArraySize != 1
                    || description.SampleDesc.Count != 1
                    || description.SampleDesc.Quality != 0
                    || description.MiscFlags != required
                    || description.BindFlags & D3D11_BIND_RENDER_TARGET.0 as u32 == 0
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "imported texture does not match the offered render target",
                    ));
                }
                let mutex = texture.cast().map_err(io::Error::other)?;
                let mut view = None;
                // SAFETY: the texture belongs to this device and its checked descriptor permits render-target use.
                unsafe { device.CreateRenderTargetView(&texture, None, Some(&mut view)) }.map_err(io::Error::other)?;
                Ok((
                    view.ok_or_else(|| io::Error::other("no render-target view for the shared texture"))?,
                    mutex,
                ))
            })
            .collect::<io::Result<_>>()?;
        Ok(Self {
            slots,
            context,
            _device: device,
        })
    }

    pub fn paint(&self, slot: u8, [red, green, blue]: [u8; 3]) -> io::Result<()> {
        let (target, mutex) = self
            .slots
            .get(usize::from(slot))
            .ok_or_else(|| io::Error::other("invalid frame slot"))?;
        // SAFETY: the interface is live. Check the original status because a timeout is a positive HRESULT.
        let status = unsafe { (Interface::vtable(mutex).AcquireSync)(Interface::as_raw(mutex), 0, 0) };
        if status.0 == WAIT_TIMEOUT.0 as i32 {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if status.0 != 0 {
            return Err(io::Error::other(WinError::from_hresult(status)));
        }
        let [red, green, blue] = [red, green, blue].map(|value| f32::from(value) / 255.0);
        // SAFETY: this worker owns the writer key and the D3D11 context.
        // Return the reader key only after submitting all GPU writes to the slot.
        unsafe {
            self.context.ClearRenderTargetView(target, &[red, green, blue, 1.0]);
            self.context.Flush();
            mutex.ReleaseSync(1).map_err(io::Error::other)?;
        }
        Ok(())
    }
}
