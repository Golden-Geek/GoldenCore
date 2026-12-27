use super::{ContractResult, DiagnosticCode, MAX_METADATA, OfficialIndex, ReleaseSession, Url, command_error};
use golden_engine::extensions::LocalId;
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};

/// A product's signed release list. Readers retain one immutable snapshot
/// while another management request checks for new releases.
pub struct OfficialCatalog {
    current: RwLock<Arc<OfficialIndex>>,
    source: Option<Source>,
}

struct Source {
    endpoint: Url,
    keys: Vec<[u8; 32]>,
    cache_namespace: Option<LocalId>,
    cache: Option<PathBuf>,
    checked: tokio::sync::Mutex<Option<Instant>>,
}

impl From<OfficialIndex> for OfficialCatalog {
    fn from(index: OfficialIndex) -> Self {
        Self {
            current: RwLock::new(Arc::new(index)),
            source: None,
        }
    }
}

impl OfficialCatalog {
    /// Check the product's seed before enabling HTTPS refresh. No I/O.
    pub fn new(endpoint: Url, keys: Vec<[u8; 32]>, seed: &[u8]) -> ContractResult<Self> {
        super::super::transport::endpoint(&endpoint)?;
        let mut catalog = Self::from(OfficialIndex::verify(seed, &keys)?);
        catalog.source = Some(Source {
            endpoint,
            keys,
            cache_namespace: None,
            cache: None,
            checked: Default::default(),
        });
        Ok(catalog)
    }

    /// Keep a new publication stream separate from previously configured feeds.
    /// Set this before opening the cache directory.
    pub fn with_cache_namespace(mut self, namespace: LocalId) -> Self {
        if let Some(source) = &mut self.source {
            source.cache_namespace = Some(namespace);
        }
        self
    }

    /// Reverify the local envelope against this build's trust roots and seed
    /// floor. Expired snapshots remain available for offline use.
    pub fn with_cache_dir(mut self, directory: &Path) -> Self {
        if let Some(source) = &mut self.source {
            let filename = source.cache_namespace.as_ref().map_or_else(
                || "extension-catalog-v1.json".to_owned(),
                |namespace| format!("extension-catalog-{namespace}-v1.json"),
            );
            let path = directory.join(filename);
            let current = self.current.get_mut().expect("catalog poisoned");
            if let Ok(Some(index)) = source.read(&path)
                && current.check_successor(&index).is_ok()
            {
                *current = Arc::new(index);
            }
            source.cache = Some(path);
        }
        self
    }

    /// Return the last accepted snapshot without waiting for any network I/O.
    pub fn snapshot(&self) -> Arc<OfficialIndex> {
        self.current.read().expect("catalog poisoned").clone()
    }

    /// Verify a fresh response and atomically persist it before publishing.
    /// A failed check leaves the prior snapshot available.
    pub async fn refresh(&self, session: &mut ReleaseSession, now: u64) -> ContractResult<()> {
        self.check(session, now, true).await
    }

    pub(crate) async fn check(&self, session: &mut ReleaseSession, now: u64, force: bool) -> ContractResult<()> {
        let Some(source) = &self.source else { return Ok(()) };
        let mut checked = source
            .checked
            .try_lock()
            .map_err(|_| command_error(DiagnosticCode::Busy, "A catalog refresh is already in progress."))?;
        if !force && checked.is_some_and(|last| last.elapsed() < Duration::from_secs(300)) {
            return Ok(());
        }
        let previous = self.snapshot();
        let next = tokio::time::timeout(
            Duration::from_secs(5),
            session.update_index(&source.endpoint, &source.keys, Some(&previous), now),
        )
        .await
        .map_err(|_| command_error(DiagnosticCode::Timeout, "Catalog refresh timed out."))??;
        if let Some(path) = &source.cache {
            source.persist(path, &next)?;
        }
        *self.current.write().expect("catalog poisoned") = Arc::new(next);
        *checked = Some(Instant::now());
        Ok(())
    }
}

impl Source {
    fn read(&self, path: &Path) -> io::Result<Option<OfficialIndex>> {
        let mut bytes = Vec::new();
        match File::open(path) {
            Ok(file) => file.take(MAX_METADATA as u64 + 1).read_to_end(&mut bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        Ok(OfficialIndex::verify(&bytes, &self.keys).ok())
    }

    fn persist(&self, path: &Path, next: &OfficialIndex) -> ContractResult<()> {
        let unavailable = |e: io::Error| {
            command_error(
                DiagnosticCode::Unavailable,
                format!("Could not store the verified catalog. {e}"),
            )
        };
        let directory = path.parent().expect("catalog cache directory");
        fs::create_dir_all(directory).map_err(unavailable)?;
        // Another process may have advanced the cache during the download.
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(path.with_extension("lock"))
            .map_err(unavailable)?;
        lock.try_lock().map_err(|error| unavailable(error.into()))?;
        if let Some(previous) = self.read(path).map_err(unavailable)? {
            previous.check_successor(next)?;
            if previous.digest == next.digest {
                return Ok(());
            }
        }
        let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(unavailable)?;
        temp.write_all(next.envelope()).map_err(unavailable)?;
        temp.as_file().sync_all().map_err(unavailable)?;
        temp.persist(path).map_err(|error| unavailable(error.error))?;
        Ok(())
    }
}
