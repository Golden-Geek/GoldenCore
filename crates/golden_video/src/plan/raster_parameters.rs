use std::sync::{Arc, Mutex};

/// Maximum number of live float4 overrides on a raster-only procedure view.
pub const MAX_RASTER_PARAMETERS: usize = 16;

/// A checked, fixed-layout prefix of app shader parameters. A presentation owner can
/// replace values without reinstalling its plan or changing the procedure's storage.
#[derive(Clone, Debug)]
pub struct RasterParameters {
    len: usize,
    values: Arc<Mutex<Box<[[f32; 4]]>>>,
}

impl RasterParameters {
    /// Create an isolated publication slot. Empty blocks leave all authored values intact.
    pub fn new(values: &[[f32; 4]]) -> Option<Self> {
        Self::valid(values).then(|| Self {
            len: values.len(),
            values: Arc::new(Mutex::new(values.into())),
        })
    }

    pub(crate) fn valid(values: &[[f32; 4]]) -> bool {
        values.len() <= MAX_RASTER_PARAMETERS && values.iter().flatten().all(|value| value.is_finite())
    }

    /// Replace the complete block as one value. Changing its layout requires a new binding.
    pub fn replace(&self, values: &[[f32; 4]]) -> bool {
        if values.len() != self.len || !Self::valid(values) {
            return false;
        }
        self.lock().copy_from_slice(values);
        true
    }

    /// Number of leading app registers this binding replaces.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether this binding leaves all app registers intact.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Box<[[f32; 4]]>> {
        self.values.lock().unwrap_or_else(|error| error.into_inner())
    }

    #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
    pub(crate) fn apply(&self, destination: &mut [[f32; 4]]) {
        destination[..self.len].copy_from_slice(&self.lock());
    }

    #[cfg(any(all(windows, feature = "d3d11"), feature = "wgpu-backend"))]
    pub(crate) fn retained_bytes(&self) -> usize {
        size_of::<Mutex<Box<[[f32; 4]]>>>() + 2 * size_of::<usize>() + self.len * size_of::<[f32; 4]>()
    }
}
