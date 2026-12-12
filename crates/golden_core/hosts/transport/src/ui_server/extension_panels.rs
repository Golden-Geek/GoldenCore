use std::{collections::BTreeMap, io};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use golden_extensions::{ExtensionDiscovery, ExtensionPackage, qualified_id};
use golden_protocol::UiExtensionPanelDescriptor;

pub(super) const ASSET_PREFIX: &str = "/extension-panels/";

/// Static package bytes served to opaque-origin frames. Tokens grant access to assets only.
#[derive(Default)]
pub(super) struct ExtensionPanels {
    descriptors: Vec<UiExtensionPanelDescriptor>,
    assets: BTreeMap<String, PanelAssets>,
}

struct PanelAssets {
    package: ExtensionPackage,
    entry: String,
}

pub(super) struct PanelAsset<'a> {
    pub(super) content_type: &'static str,
    pub(super) bytes: &'a [u8],
    token: &'a str,
}

impl ExtensionPanels {
    pub(super) fn prepare(discovery: Option<&ExtensionDiscovery>) -> io::Result<Self> {
        let mut catalog = Self::default();
        let Some(discovery) = discovery else {
            return Ok(catalog);
        };
        for package in discovery.packages() {
            let manifest = package.manifest();
            for panel in &manifest.panels {
                let mut random = [0; 32];
                getrandom::fill(&mut random).map_err(io::Error::other)?;
                let token = URL_SAFE_NO_PAD.encode(random);
                let qualify = |id: &String| qualified_id(&manifest.id, id);
                catalog.descriptors.push(UiExtensionPanelDescriptor {
                    id: qualify(&panel.id),
                    label: panel.label.clone(),
                    path: format!("{ASSET_PREFIX}{token}/{}", panel.entry),
                    node_types: panel.nodes.iter().map(qualify).collect(),
                    operations: panel.operations.iter().map(qualify).collect(),
                });
                catalog.assets.insert(
                    token,
                    PanelAssets {
                        package: package.clone(),
                        entry: panel.entry.clone(),
                    },
                );
            }
        }
        Ok(catalog)
    }

    pub(super) fn descriptors(&self) -> &[UiExtensionPanelDescriptor] {
        &self.descriptors
    }

    pub(super) fn asset<'a>(&'a self, path: &'a str) -> Option<PanelAsset<'a>> {
        let (token, file) = path.strip_prefix(ASSET_PREFIX)?.split_once('/')?;
        let panel = self.assets.get(token)?;
        let content_type = if file == panel.entry {
            "text/html; charset=utf-8"
        } else {
            asset_content_type(file)?
        };
        Some(PanelAsset {
            content_type,
            bytes: panel.package.asset(file)?,
            token,
        })
    }
}

impl PanelAsset<'_> {
    pub(super) fn policy(&self, authority: &str, frontend_origins: &str) -> String {
        let origin = format!("http://{authority}");
        let scope = format!("{origin}{ASSET_PREFIX}{}/", self.token);
        format!(
            "default-src 'none'; script-src {scope} 'unsafe-inline'; style-src {scope} 'unsafe-inline'; \
             img-src {scope} data: blob:; font-src {scope} data:; media-src {scope} blob:; \
             connect-src {scope}; base-uri 'none'; form-action 'none'; frame-ancestors {origin} {frontend_origins}; \
             sandbox allow-scripts"
        )
    }
}

fn asset_content_type(file: &str) -> Option<&'static str> {
    Some(match file.rsplit_once('.')?.1 {
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" => "application/json",
        "txt" | "wgsl" => "text/plain; charset=utf-8",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => return None,
    })
}
