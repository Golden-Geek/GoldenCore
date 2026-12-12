use std::{io, path::Path};

use golden_transport_server::UiAsset;

pub fn workbench_assets(directory: &Path) -> io::Result<&'static [UiAsset]> {
    fn collect(directory: &Path, prefix: &str, assets: &mut Vec<UiAsset>) -> io::Result<()> {
        for entry in std::fs::read_dir(directory)? {
            let entry = entry?;
            let route = format!("{prefix}/{}", entry.file_name().to_string_lossy());
            if entry.file_type()?.is_dir() {
                collect(&entry.path(), &route, assets)?;
                continue;
            }
            let content_type = match route.rsplit_once('.').map(|(_, extension)| extension) {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript; charset=utf-8",
                Some("css") => "text/css; charset=utf-8",
                Some("svg") => "image/svg+xml",
                Some("ttf") => "font/ttf",
                Some("woff2") => "font/woff2",
                _ => return Err(io::Error::other(format!("unsupported fixture asset {route}"))),
            };
            assets.push(UiAsset {
                path: route.leak(),
                content_type,
                bytes: std::fs::read(entry.path())?.leak(),
            });
        }
        Ok(())
    }

    let mut assets = Vec::new();
    collect(directory, "", &mut assets)?;
    Ok(assets.leak())
}
