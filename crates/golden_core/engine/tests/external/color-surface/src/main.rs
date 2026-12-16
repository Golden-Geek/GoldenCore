use std::{
    error::Error,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use golden_io::owned_process::take_inherited_control;

mod control;
mod editor;
mod texture;

const OCEAN: [u8; 3] = [34, 100, 220];
const AMBER: [u8; 3] = [246, 154, 36];
const ROSE: [u8; 3] = [222, 76, 121];

struct Model {
    rgb: AtomicU32,
    streaming: AtomicBool,
}

impl Model {
    fn new() -> Self {
        Self {
            rgb: AtomicU32::new(u32::from_le_bytes([OCEAN[0], OCEAN[1], OCEAN[2], 0])),
            streaming: AtomicBool::new(false),
        }
    }

    fn color(&self) -> [u8; 3] {
        let [red, green, blue, _] = self.rgb.load(Ordering::Acquire).to_le_bytes();
        [red, green, blue]
    }

    fn set_color(&self, [red, green, blue]: [u8; 3]) {
        self.rgb
            .store(u32::from_le_bytes([red, green, blue, 0]), Ordering::Release);
    }
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut args = std::env::args_os().skip(1);
    let argument = args
        .next()
        .ok_or_else(|| io::Error::other("expected an inherited Golden control endpoint"))?;
    if args.next().is_some() {
        return Err(io::Error::other("expected only the inherited control argument").into());
    }
    // SAFETY: Golden passes the endpoint as its only argument at launch, and this process claims it once.
    let pipe = unsafe { take_inherited_control(&argument)? };
    let model = Arc::new(Model::new());
    let mut editor = editor::Editor::new(model.clone())?;
    let worker = thread::Builder::new()
        .name("color-surface-d3d11".into())
        .spawn(move || control::run(pipe, &model))?;
    while !worker.is_finished() {
        editor.update();
        thread::sleep(Duration::from_millis(8));
    }
    worker.join().map_err(|_| io::Error::other("GPU owner panicked"))?
}
