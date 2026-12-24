use std::{io, net::IpAddr, sync::Arc, time::Duration};

use golden_engine::extensions::{ContractResult, DiagnosticCode, InstallPlanPhase};
use reqwest::{
    Client, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect, retry,
};
use tokio::sync::watch;

use super::{command_error, invalid};

/// Per-plan network budget, including metadata, redirects and abandoned candidates.
#[derive(Clone, Copy, Debug)]
pub struct DownloadLimits {
    /// Maximum number of HTTP requests. Zero allows only cache hits.
    pub requests: usize,
    /// Maximum aggregate response body bytes.
    pub bytes: usize,
    /// Wall time for one resource including redirects and response body.
    pub timeout: Duration,
}

impl Default for DownloadLimits {
    fn default() -> Self {
        Self {
            requests: 128,
            bytes: 256 * 1024 * 1024,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Monotonic totals for this acquisition session.
#[derive(Default, Clone, Copy, Debug)]
pub struct DownloadProgress {
    /// Requests started, including redirect hops.
    pub requests: usize,
    /// Body bytes received, including release metadata.
    pub bytes: usize,
}

// Filter at the connector, so a second DNS lookup cannot change the approved peer.
struct PublicDns;

pub(crate) fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !matches!(
            v4.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        // Global unicast only. Exclude special use, documentation and transition ranges.
        IpAddr::V6(v6) => {
            matches!(v6.segments()[0], 0x2000..=0x3fff)
                && !matches!(
                    v6.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

impl Resolve for PublicDns {
    fn resolve(&self, name: Name) -> Resolving {
        Box::pin(async move {
            let peers: Vec<_> = tokio::net::lookup_host((name.as_str(), 0))
                .await?
                .filter(|peer| public_ip(peer.ip()))
                .collect();
            if peers.is_empty() {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "no public address").into());
            }
            Ok(Box::new(peers.into_iter()) as Addrs)
        })
    }
}

pub(super) fn client() -> ContractResult<Client> {
    Client::builder()
        .user_agent("Golden-Extension-Manager")
        .dns_resolver(Arc::new(PublicDns))
        .https_only(true)
        .no_proxy()
        .referer(false)
        .retry(retry::never())
        .no_brotli()
        .no_gzip()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(5))
        .redirect(redirect::Policy::none())
        .build()
        .map_err(|_| command_error(DiagnosticCode::Unavailable, "Could not start the release client."))
}

pub(super) fn endpoint(url: &Url) -> ContractResult<()> {
    if url.scheme() != "https"
        || url.domain().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid(
            "Expected a public HTTPS release URL without credentials or fragment.",
        ));
    }
    Ok(())
}

pub(crate) fn allowed_redirect(from: &Url, to: &Url) -> bool {
    endpoint(to).is_ok()
        && (from.origin() == to.origin()
            || (from.host_str() == Some("github.com")
                && from.port().is_none()
                && to.port().is_none()
                && matches!(
                    to.host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )))
}

pub(super) struct Transport {
    pub(super) http: Client,
    limits: DownloadLimits,
    pub(super) progress: watch::Sender<DownloadProgress>,
    pub(super) cancel: watch::Sender<bool>,
    pub(super) observer: Option<Box<dyn Fn(InstallPlanPhase, DownloadProgress) + Send + Sync>>,
}

impl Transport {
    pub(super) fn new(limits: DownloadLimits) -> ContractResult<Self> {
        Ok(Self {
            http: client()?,
            limits,
            progress: watch::channel(DownloadProgress::default()).0,
            cancel: watch::channel(false).0,
            observer: None,
        })
    }

    pub(super) fn check(&self) -> ContractResult<()> {
        if *self.cancel.borrow() {
            return Err(cancelled());
        }
        Ok(())
    }

    pub(super) fn report(&self, phase: InstallPlanPhase) {
        if let Some(observer) = &self.observer {
            let totals = *self.progress.borrow();
            observer(phase, totals);
        }
    }

    pub(super) fn offline(&self) -> bool {
        self.limits.requests == 0
    }

    pub(super) async fn get(&mut self, url: &Url, limit: usize, missing: &str) -> ContractResult<Vec<u8>> {
        let mut stop = self.cancel.subscribe();
        self.check()?;
        tokio::select! {
            biased;
            _ = stop.wait_for(|cancel| *cancel) => Err(cancelled()),
            result = tokio::time::timeout(self.limits.timeout, self.download(url,limit,missing)) =>
                result.map_err(|_| command_error(DiagnosticCode::Timeout, "Release request exceeded the time limit."))?,
        }
    }

    async fn download(&mut self, origin: &Url, limit: usize, missing: &str) -> ContractResult<Vec<u8>> {
        endpoint(origin)?;
        let mut url = origin.clone();
        let mut redirects = 0;
        let mut response = loop {
            if self.progress.borrow().requests >= self.limits.requests {
                return Err(command_error(
                    DiagnosticCode::Unavailable,
                    if self.limits.requests == 0 {
                        format!(
                            "Offline, missing {}{}.",
                            origin.host_str().unwrap_or_default(),
                            origin.path()
                        )
                    } else {
                        "Release request budget exhausted.".to_owned()
                    },
                ));
            }
            self.progress.send_modify(|progress| progress.requests += 1);
            self.report(InstallPlanPhase::Fetching);
            self.check()?;
            let mut request = self.http.get(url.clone());
            if url.host_str() == Some("api.github.com") {
                request = request
                    .header("Accept", "application/vnd.github+json")
                    .header("X-GitHub-Api-Version", "2022-11-28");
            }
            let response = request.send().await.map_err(|_| {
                command_error(
                    DiagnosticCode::Unavailable,
                    "Could not reach the public HTTPS release server.",
                )
            })?;
            let status = response.status();
            if status == reqwest::StatusCode::OK {
                break response;
            }
            if status.is_redirection() {
                if redirects >= 4 {
                    return Err(invalid("Release redirect limit exceeded."));
                }
                redirects += 1;
                let next = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok())
                    .and_then(|value| url.join(value).ok())
                    .filter(|next| allowed_redirect(origin, next))
                    .ok_or_else(|| invalid("Blocked release redirect outside the allowed HTTPS origin."))?;
                url = next;
                continue;
            }
            let message = match status.as_u16() {
                404 => missing.to_owned(),
                403 | 429 => "Release server refused or rate-limited the request.".to_owned(),
                _ => format!("Release server returned HTTP {}.", status.as_u16()),
            };
            return Err(command_error(DiagnosticCode::Unavailable, message));
        };
        let check_size = |length: u64, aggregate: usize| {
            if length > limit as u64 {
                Err(invalid("Release download exceeds its size limit."))
            } else if length > self.limits.bytes.saturating_sub(aggregate) as u64 {
                Err(invalid("Aggregate release download byte budget exhausted."))
            } else {
                Ok(())
            }
        };
        let prior = self.progress.borrow().bytes;
        check_size(response.content_length().unwrap_or_default(), prior)?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| command_error(DiagnosticCode::Unavailable, "Release download was interrupted."))?
        {
            check_size((bytes.len() + chunk.len()) as u64, prior)?;
            bytes.extend_from_slice(&chunk);
            self.progress.send_modify(|progress| progress.bytes += chunk.len());
            // Bound IPC volume even for a server sending single-byte chunks.
            if self.progress.borrow().bytes % (256 * 1024) < chunk.len() {
                self.report(InstallPlanPhase::Fetching);
            }
        }
        Ok(bytes)
    }
}

fn cancelled() -> Box<golden_engine::extensions::Diagnostic> {
    command_error(DiagnosticCode::Cancelled, "Release acquisition cancelled.")
}
