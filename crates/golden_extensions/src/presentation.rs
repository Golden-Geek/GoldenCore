use std::io::Cursor;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{ContractResult, PackageArtifact, PackageFile, PackagePath, package::invalid_package};

impl PackageArtifact {
    /// A bounded raster icon for trusted host UI surfaces.
    pub fn presentation_icon_url(&self) -> Option<String> {
        let path = self.manifest().presentation.as_ref()?.icon.as_ref()?.as_str();
        let bytes = self.file(path)?;
        let format = ImageFormat::from_path(path).ok()?;
        if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)
            || image::guess_format(bytes).ok()? != format
        {
            return None;
        }
        let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
        let mut limits = Limits::default();
        limits.max_image_width = Some(512);
        limits.max_image_height = Some(512);
        limits.max_alloc = Some(4 * 1024 * 1024);
        reader.limits(limits);
        reader.decode().ok()?;
        Some(format!(
            "data:{};base64,{}",
            format.to_mime_type(),
            STANDARD.encode(bytes)
        ))
    }
}

/// Optional information shown in extension listings and release details.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackagePresentation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub website: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub icon: Option<PackagePath>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<PackageScreenshot>>", optional)]
    pub screenshots: Vec<PackageScreenshot>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackageScreenshot {
    pub path: PackagePath,
    pub caption: String,
}

impl PackagePresentation {
    pub(crate) fn check(&self, files: &[PackageFile]) -> ContractResult<()> {
        let text =
            |value: &str, max| !value.trim().is_empty() && value.len() <= max && !value.chars().any(char::is_control);
        for (name, value, max) in [("author", &self.author, 128), ("summary", &self.summary, 240)] {
            if value.as_ref().is_some_and(|value| !text(value, max)) {
                return Err(invalid_package(
                    &format!("/presentation/{name}"),
                    format!("expected nonempty plain text of at most {max} UTF-8 bytes"),
                ));
            }
        }
        if self.tags.len() > 12 || self.tags.iter().any(|tag| !text(tag, 48)) {
            return Err(invalid_package(
                "/presentation/tags",
                "expected up to 12 tags of at most 48 UTF-8 bytes each",
            ));
        }
        if self
            .website
            .as_ref()
            .is_some_and(|website| !text(website, 2048) || parse_website(website).is_none())
        {
            return Err(invalid_package(
                "/presentation/website",
                "expected an HTTPS URL without credentials",
            ));
        }
        let image = |field: &str, path: &PackagePath, max| {
            if matches!(
                path.as_str().rsplit_once('.'),
                Some((_, "png" | "jpg" | "jpeg" | "webp"))
            ) && files
                .iter()
                .any(|file| file.path == *path && (1..=max).contains(&file.bytes))
            {
                Ok(())
            } else {
                Err(invalid_package(
                    field,
                    format!("expected a packaged PNG, JPEG or WebP of at most {max} bytes"),
                ))
            }
        };
        if let Some(icon) = &self.icon {
            image("/presentation/icon", icon, 48 * 1024)?;
        }
        if self.screenshots.len() > 4 {
            return Err(invalid_package(
                "/presentation/screenshots",
                "expected at most four screenshots",
            ));
        }
        for (index, screenshot) in self.screenshots.iter().enumerate() {
            let field = format!("/presentation/screenshots/{index}");
            image(&field, &screenshot.path, 1024 * 1024)?;
            if !text(&screenshot.caption, 240) {
                return Err(invalid_package(
                    &field,
                    "expected a plain-text caption of at most 240 UTF-8 bytes",
                ));
            }
        }
        Ok(())
    }

    /// Resolves the declared project page for an explicit user action.
    pub fn website_url(&self) -> Option<url::Url> {
        self.website.as_deref().and_then(parse_website)
    }
}

fn parse_website(website: &str) -> Option<url::Url> {
    let url = url::Url::parse(website).ok()?;
    (website.starts_with("https://")
        && url.scheme() == "https"
        && url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none())
    .then_some(url)
}
