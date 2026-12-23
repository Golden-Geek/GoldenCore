use std::time::Duration;

use golden_engine::extensions::{ArchiveLimits, ContractResult, DiagnosticCode, PackageVersion};
use reqwest::{Client, Url, redirect};
use serde::Deserialize;

use super::command_error;

const MAX_METADATA: usize = 2 * 1024 * 1024;
const MAX_ARCHIVE: usize = ArchiveLimits::MAXIMUM.max_archive_bytes as usize;

#[derive(Clone, Debug)]
pub(super) struct Repository {
    owner: String,
    name: String,
}

impl Repository {
    pub(super) fn parse(input: &str) -> ContractResult<Self> {
        let invalid = || {
            command_error(
                DiagnosticCode::Rejected,
                "Enter a public GitHub repository URL, such as https://github.com/owner/repository.",
            )
        };
        if input.len() > 300 {
            return Err(invalid());
        }
        let url = Url::parse(input.trim()).map_err(|_| invalid())?;
        if !is_https_host(&url, &["github.com"]) || url.query().is_some() || url.fragment().is_some() {
            return Err(invalid());
        }
        let (owner, name) = url
            .path()
            .trim_end_matches('/')
            .strip_prefix('/')
            .and_then(|path| path.split_once('/'))
            .ok_or_else(invalid)?;
        let name = name.strip_suffix(".git").unwrap_or(name);
        if owner.is_empty()
            || owner.len() > 39
            || !owner.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
            || !safe_name(name)
        {
            return Err(invalid());
        }
        Ok(Self {
            owner: owner.to_ascii_lowercase(),
            name: name.to_ascii_lowercase(),
        })
    }

    pub(super) fn url(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.name)
    }

    pub(super) async fn release(
        &self,
        http: &Client,
        version: Option<&PackageVersion>,
    ) -> ContractResult<Option<Download>> {
        let mut url = Url::parse(&format!(
            "https://api.github.com/repos/{}/{}/releases",
            self.owner, self.name
        ))
        .expect("validated GitHub repository");
        url.query_pairs_mut().append_pair("per_page", "50");
        let bytes = fetch(http, url, MAX_METADATA).await?;
        let releases = serde_json::from_slice(&bytes)
            .map_err(|_| command_error(DiagnosticCode::InvalidPayload, "GitHub returned invalid release data."))?;
        self.select(releases, version)
    }

    pub(super) fn select(
        &self,
        releases: Vec<Release>,
        requested: Option<&PackageVersion>,
    ) -> ContractResult<Option<Download>> {
        let latest = releases
            .into_iter()
            .filter_map(|release| {
                let version: PackageVersion = release
                    .tag_name
                    .strip_prefix('v')
                    .unwrap_or(&release.tag_name)
                    .parse()
                    .ok()?;
                if release.draft
                    || release.prerelease
                    || !version.version().pre.is_empty()
                    || requested.is_some_and(|expected| expected != &version)
                {
                    return None;
                }
                let mut assets = release
                    .assets
                    .into_iter()
                    .filter(|asset| asset.state == "uploaded" && asset.name.ends_with(".golden-extension"))
                    .peekable();
                assets.peek()?;
                Some((version, release.tag_name, assets))
            })
            .max_by(|(left, _, _), (right, _, _)| left.version().cmp_precedence(right.version()));
        let Some((version, tag, mut assets)) = latest else {
            return Ok(None);
        };
        let asset = assets.next().expect("selected release has an archive");
        if assets.next().is_some() {
            return Err(command_error(
                DiagnosticCode::Conflict,
                "The release must contain one .golden-extension archive.",
            ));
        }
        if !safe_name(&asset.name) || asset.size == 0 || asset.size > MAX_ARCHIVE {
            return Err(command_error(
                DiagnosticCode::InvalidPayload,
                "The release archive has an invalid name or size.",
            ));
        }
        let mut url = Url::parse(&self.url()).expect("validated GitHub repository");
        url.path_segments_mut()
            .expect("GitHub URL")
            .extend(["releases", "download", &tag, &asset.name]);
        Ok(Some(Download {
            version,
            url,
            size: asset.size,
        }))
    }
}

#[derive(Deserialize)]
pub(super) struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: usize,
}

pub(super) struct Download {
    pub version: PackageVersion,
    url: Url,
    size: usize,
}

impl Download {
    pub(super) async fn read(&self, http: &Client) -> ContractResult<Vec<u8>> {
        let bytes = fetch(http, self.url.clone(), self.size).await?;
        if bytes.len() != self.size {
            return Err(command_error(
                DiagnosticCode::InvalidPayload,
                "The release archive size changed.",
            ));
        }
        Ok(bytes)
    }
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

fn is_https_host(url: &Url, hosts: &[&str]) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.host_str().is_some_and(|host| hosts.contains(&host))
}

pub(super) fn client() -> ContractResult<Client> {
    Client::builder()
        .user_agent("Golden-Extension-Manager")
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && is_https_host(
                    attempt.url(),
                    &[
                        "api.github.com",
                        "github.com",
                        "release-assets.githubusercontent.com",
                        "objects.githubusercontent.com",
                    ],
                )
            {
                attempt.follow()
            } else {
                attempt.error("unexpected GitHub redirect")
            }
        }))
        .build()
        .map_err(|_| command_error(DiagnosticCode::Unavailable, "Could not start the GitHub connection."))
}

async fn fetch(http: &Client, url: Url, limit: usize) -> ContractResult<Vec<u8>> {
    let github_api = url.host_str() == Some("api.github.com");
    let mut request = http.get(url);
    if github_api {
        request = request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
    }
    let mut response = request
        .send()
        .await
        .map_err(|_| command_error(DiagnosticCode::Unavailable, "Could not reach GitHub."))?;
    let status = response.status();
    if !status.is_success() {
        let message = match status.as_u16() {
            404 => "The public GitHub repository or release could not be found.".into(),
            403 | 429 => "GitHub rejected the request or limited the request rate. Try again later.".into(),
            _ => format!("GitHub returned HTTP {}.", status.as_u16()),
        };
        return Err(command_error(DiagnosticCode::Unavailable, message));
    }
    let too_large = || {
        command_error(
            DiagnosticCode::InvalidPayload,
            "The GitHub download exceeds its size limit.",
        )
    };
    if response.content_length().is_some_and(|length| length > limit as u64) {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| command_error(DiagnosticCode::Unavailable, "The GitHub download was interrupted."))?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(too_large());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
