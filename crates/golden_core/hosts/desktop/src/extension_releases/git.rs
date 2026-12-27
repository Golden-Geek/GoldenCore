use golden_engine::extensions::{
    ContentDigest, ContractResult, DiagnosticCode, GitRepository, PackageDependency, PackageId, PackageProvenance,
    PackageVersion,
};
use reqwest::Url;
use serde::Deserialize;

use super::{Candidate, MAX_METADATA, ReleaseSession, command_error, invalid, order};

const PAGE_SIZE: usize = 50;
const MAX_PAGES: usize = 20;
const RELEASE_REF: &str = "-/raw/golden-releases-v1/";

#[derive(Deserialize)]
struct GitHubRelease {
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
    digest: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitIndex {
    format: String,
    package: PackageId,
    releases: Vec<GitRelease>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GitRelease {
    version: PackageVersion,
    file: String,
    size: usize,
    sha256: ContentDigest,
    dependencies: Vec<PackageDependency>,
}

fn archive_name(name: &str) -> ContractResult<()> {
    if name.len() > 128
        || !name.ends_with(".golden-extension")
        || name.starts_with('.')
        || !name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        return Err(invalid(
            "Expected a single .golden-extension filename without path components.",
        ));
    }
    Ok(())
}

impl ReleaseSession {
    /// List prebuilt releases newest first. Callers must opt in to prereleases.
    /// This reads metadata only and never checks out or executes repository code.
    pub async fn enumerate(&mut self, repository: &GitRepository) -> ContractResult<Vec<Candidate>> {
        self.transport.check()?;
        if let Some(list) = self.catalogs.get(repository) {
            return Ok(list.clone());
        }
        let mut list = if let Some((owner, name)) = repository.github() {
            self.github(repository, owner, name).await?
        } else {
            self.git_index(repository).await?
        };
        order(&mut list)?;
        if list.is_empty() {
            return Err(command_error(
                DiagnosticCode::Unavailable,
                "No published release contains a prebuilt .golden-extension archive.",
            ));
        }
        self.catalogs.insert(repository.clone(), list.clone());
        Ok(list)
    }

    async fn github(&mut self, repository: &GitRepository, owner: &str, name: &str) -> ContractResult<Vec<Candidate>> {
        let mut list = Vec::new();
        for page in 1..=MAX_PAGES {
            let url = Url::parse(&format!(
                "https://api.github.com/repos/{owner}/{name}/releases?per_page={PAGE_SIZE}&page={page}"
            ))
            .expect("validated GitHub repository");
            let bytes = self
                .transport
                .get(&url, MAX_METADATA, "Public GitHub repository not found.")
                .await?;
            let rows: Vec<GitHubRelease> =
                serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid GitHub release data."))?;
            let count = rows.len();
            if count > PAGE_SIZE {
                return Err(invalid("GitHub release page exceeds its entry limit."));
            }
            for row in rows {
                if row.draft {
                    continue;
                }
                let Ok(version) = row.tag_name.strip_prefix('v').unwrap_or(&row.tag_name).parse() else {
                    continue;
                };
                let mut assets = row
                    .assets
                    .into_iter()
                    .filter(|asset| asset.state == "uploaded" && asset.name.ends_with(".golden-extension"));
                let Some(asset) = assets.next() else { continue };
                if assets.next().is_some() {
                    return Err(command_error(
                        DiagnosticCode::Conflict,
                        format!("Release {version} must contain one .golden-extension archive."),
                    ));
                }
                archive_name(&asset.name)?;
                let digest = asset
                    .digest
                    .map(|value| {
                        value
                            .strip_prefix("sha256:")
                            .and_then(|hex| hex.parse().ok())
                            .ok_or_else(|| invalid("Invalid GitHub release digest."))
                    })
                    .transpose()?;
                let mut url = Url::parse(repository.as_str()).expect("validated repository");
                url.path_segments_mut()
                    .expect("HTTPS")
                    .extend(["releases", "download", &row.tag_name, &asset.name]);
                list.push(Candidate {
                    provenance: PackageProvenance::Git {
                        url: repository.clone(),
                    },
                    version,
                    prerelease: row.prerelease,
                    url,
                    size: asset.size,
                    digest,
                    id: None,
                    dependencies: None,
                    manifest: None,
                    apps: Vec::new(),
                });
            }
            if count < PAGE_SIZE {
                return Ok(list);
            }
        }
        Err(command_error(
            DiagnosticCode::Unavailable,
            "GitHub release page budget exhausted.",
        ))
    }

    async fn git_index(&mut self, repository: &GitRepository) -> ContractResult<Vec<Candidate>> {
        let url = Url::parse(&format!("{repository}/{RELEASE_REF}index.json")).expect("validated repository");
        let bytes = self.transport.get(&url,MAX_METADATA,
            "Missing golden-releases-v1/index.json. This Git server must expose the Golden release branch over HTTPS.").await?;
        let index: GitIndex =
            serde_json::from_slice(&bytes).map_err(|_| invalid("Invalid Golden Git release index."))?;
        if index.format != "golden.releases/1" {
            return Err(command_error(
                DiagnosticCode::Unsupported,
                "Unsupported Golden Git release index version.",
            ));
        }
        index
            .releases
            .into_iter()
            .map(|row| {
                archive_name(&row.file)?;
                Ok(Candidate {
                    provenance: PackageProvenance::Git {
                        url: repository.clone(),
                    },
                    version: row.version,
                    prerelease: false,
                    url: url.join(&row.file).expect("validated archive filename"),
                    size: row.size,
                    digest: Some(row.sha256),
                    id: Some(index.package.clone()),
                    dependencies: Some(row.dependencies),
                    manifest: None,
                    apps: Vec::new(),
                })
            })
            .collect()
    }
}
