use super::*;
use crate::extension_releases::{DownloadLimits, DownloadProgress, OfficialIndex};
use golden_engine::extensions::{
    ExtensionStatus, HostDescription, InstallInput, InstallPlanPhase as Phase, InstallPlanRef, PackageApproval,
    WireCounter, native_helper::NativeHelperTrust,
};
use golden_engine::extensions::{InstallRevision, PackageProfile};
use std::{
    collections::BTreeSet,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(crate) type Observer = Arc<dyn Fn(InstallProgress) + Send + Sync>;

fn event(plan: InstallPlanRef, phase: Phase, totals: DownloadProgress) -> InstallProgress {
    InstallProgress {
        plan,
        phase,
        requests: totals.requests as u32,
        bytes: WireCounter::new(totals.bytes as u64),
    }
}

pub(crate) struct Installations {
    catalog: Option<OfficialCatalog>,
    state: Mutex<Acquisition>,
}

#[derive(Default)]
struct Acquisition {
    active: Option<(InstallPlanRef, tokio::sync::watch::Sender<bool>)>,
    pending: Option<Pending>,
}

struct Pending {
    plan: InstallPlanRef,
    baseline: PackageProfile,
    missing: Option<PackageId>,
    draft: Draft,
}

struct Draft {
    index: Option<Arc<OfficialIndex>>,
    target: InstallTarget,
    local: Option<PackageArtifact>,
    path: Option<PathBuf>,
    session: ReleaseSession,
    optional: BTreeSet<(PackageId, PackageId)>,
    expires: Instant,
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl Installations {
    pub fn new(catalog: Option<OfficialCatalog>) -> Self {
        Self {
            catalog,
            state: Mutex::default(),
        }
    }

    pub fn refresh(&self) -> ContractResult<()> {
        if self.catalog.is_none() {
            return Ok(());
        }
        self.refresh_with(&mut ReleaseSession::new(Default::default())?)
    }

    pub(crate) fn refresh_with(&self, session: &mut ReleaseSession) -> ContractResult<()> {
        let Some(catalog) = &self.catalog else { return Ok(()) };
        tokio::runtime::Handle::current().block_on(catalog.refresh(session, now()))
    }

    pub fn catalog(&self, host: Option<&HostDescription>) -> Reply {
        let index = self.catalog.as_ref().map(OfficialCatalog::snapshot);
        Reply::OfficialCatalog {
            configured: index.is_some(),
            fresh: index.as_ref().is_some_and(|index| index.is_fresh(now())),
            releases: index.as_deref().map(|index| index.listings(host)).unwrap_or_default(),
        }
    }

    pub fn official_updates(
        &self,
        current: &ExtensionStatus,
        host: Option<&HostDescription>,
    ) -> Vec<ExtensionRepositoryUpdate> {
        let index = self.catalog.as_ref().map(OfficialCatalog::snapshot);
        current
            .locked
            .iter()
            .filter_map(|(package, locked)| {
                if !matches!(
                    locked.provenance,
                    golden_engine::extensions::PackageProvenance::Official { .. }
                ) {
                    return None;
                }
                let (_, releases) = index.as_ref()?.lookup(package)?;
                let latest = releases
                    .iter()
                    .find(|r| !r.is_prerelease() && host.is_none_or(|host| r.matches_host(host)))?;
                latest
                    .version()
                    .version()
                    .cmp_precedence(locked.version.version())
                    .is_gt()
                    .then(|| ExtensionRepositoryUpdate {
                        package: package.clone(),
                        version: latest.version().clone(),
                    })
            })
            .collect()
    }

    pub fn cancel<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        plan: InstallPlanRef,
    ) -> ContractResult<Reply> {
        let mut slot = self.state.lock().expect("installation acquisition poisoned");
        if let Some((active, stop)) = &slot.active
            && *active == plan
        {
            stop.send_replace(true);
        } else {
            if slot.pending.as_ref().is_some_and(|p| p.plan == plan)
                && slot.pending.take().is_some_and(|p| p.missing.is_some())
            {
                return Ok(Reply::Cancelled);
            }
            runtime.extensions().cancel_installation(plan)?;
        }
        Ok(Reply::Cancelled)
    }

    pub fn discard_draft(&self) {
        self.state.lock().expect("installation acquisition poisoned").pending = None;
    }

    pub fn revise<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        plan: InstallPlanRef,
        revision: InstallRevision,
        observer: Observer,
    ) -> ContractResult<Reply> {
        let stale = || {
            command_error(
                DiagnosticCode::StaleGeneration,
                "The installation choices changed. Start a new review.",
            )
        };
        let mut pending = {
            let mut slot = self.state.lock().expect("installation acquisition poisoned");
            slot.pending.take_if(|p| p.plan == plan).ok_or_else(stale)?
        };
        let manager = runtime.extensions();
        if Instant::now() >= pending.draft.expires {
            return Err(stale());
        }
        match revision {
            InstallRevision::Source { package, url } if pending.missing.as_ref() == Some(&package) => {
                pending.draft.session.sources.insert(package, url);
            }
            InstallRevision::Optional {
                consumer,
                package,
                selected,
            } if pending.missing.is_none() => {
                let review = manager.review_installation(plan)?;
                if !review
                    .items
                    .iter()
                    .any(|item| item.selection.package == consumer && item.optional.iter().any(|e| e.id == package))
                {
                    return Err(stale());
                }
                if selected {
                    pending.draft.optional.insert((consumer, package));
                } else {
                    pending.draft.optional.remove(&(consumer, package));
                }
                manager.cancel_installation(plan)?;
            }
            InstallRevision::RequiredOnly if pending.missing.is_some() && !pending.draft.optional.is_empty() => {
                pending.draft.optional.clear();
            }
            _ => return Err(stale()),
        }
        self.resolve(runtime, pending.draft, Some((plan, pending.baseline)), observer)
    }

    pub fn plan<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        target: InstallTarget,
        path: Option<PathBuf>,
        offline: bool,
        observer: Observer,
    ) -> ContractResult<Reply> {
        let mut limits = DownloadLimits::default();
        if offline {
            limits.requests = 0;
        }
        self.acquire(runtime, target, path, ReleaseSession::new(limits)?, observer)
    }

    pub(crate) fn acquire<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        target: InstallTarget,
        path: Option<PathBuf>,
        session: ReleaseSession,
        observer: Observer,
    ) -> ContractResult<Reply> {
        self.resolve(
            runtime,
            Draft {
                index: None,
                target,
                path,
                local: None,
                session,
                optional: BTreeSet::new(),
                expires: Instant::now() + Duration::from_secs(900),
            },
            None,
            observer,
        )
    }

    fn resolve<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        mut draft: Draft,
        prior: Option<(InstallPlanRef, PackageProfile)>,
        observer: Observer,
    ) -> ContractResult<Reply> {
        let manager = runtime.extensions();
        let (epoch, snapshot) = manager.installation_snapshot()?;
        if prior.is_some_and(|(previous, profile)| previous.epoch != epoch || &profile != snapshot.profile()) {
            return Err(command_error(
                DiagnosticCode::StaleGeneration,
                "The installation profile changed. Review again.",
            ));
        }
        let plan = snapshot.reference(epoch);
        let stop = draft.session.cancellation();
        let totals = draft.session.progress();
        {
            let mut slot = self.state.lock().expect("installation acquisition poisoned");
            if slot.active.is_some() {
                return Err(command_error(
                    DiagnosticCode::Busy,
                    "An installation is already resolving.",
                ));
            }
            slot.pending = None;
            slot.active = Some((plan, stop.clone()));
        }
        let notify = |phase| {
            let progress = *totals.borrow();
            observer(event(plan, phase, progress));
        };
        let progress = observer.clone();
        draft
            .session
            .observe(move |phase, totals| progress(event(plan, phase, totals)));
        notify(Phase::Resolving);
        let mut solve = || {
            let registry = runtime.extension_registry();
            if let Some(path) = draft.path.take() {
                notify(Phase::Verifying);
                let file = std::fs::File::open(path)
                    .map_err(|error| command_error(DiagnosticCode::Unavailable, error.to_string()))?;
                draft.local = Some(PackageArtifact::read(file, registry.description().archive_limits)?);
            }
            if draft.index.is_none()
                && let Some(catalog) = &self.catalog
            {
                // Pin the catalog across optional-edge and source revisions.
                // The first online acquisition shares the plan's cancellation and byte budget.
                if !draft.session.is_offline()
                    && let Err(issue) =
                        tokio::runtime::Handle::current().block_on(catalog.check(&mut draft.session, now(), false))
                {
                    if issue.code == DiagnosticCode::Cancelled {
                        return Err(issue);
                    }
                    eprintln!("Using the last verified extension catalog. {}", issue.message);
                }
                draft.index = Some(catalog.snapshot());
            }
            let builtins: Vec<_> = registry.builtin_implementations().collect();
            let input = InstallInput {
                host: registry.description(),
                builtins: &builtins,
                profile: snapshot.profile(),
                installed: snapshot.artifacts(),
                target: &draft.target,
                local: draft.local.as_ref(),
                optional: &draft.optional,
                limits: Default::default(),
            };
            tokio::runtime::Handle::current().block_on(draft.session.solve(input, draft.index.as_deref()))
        };
        let solution = solve();
        draft.session.detach_observer();
        // Transfer cancellation ownership under one lock so there is no gap
        // between the last network check and the engine retaining the review.
        let result = {
            let mut slot = self.state.lock().expect("installation acquisition poisoned");
            slot.active = None;
            if *stop.borrow() {
                Ok(Reply::Cancelled)
            } else if let Err(issue) = solution {
                let profile = snapshot.profile();
                if issue.code == DiagnosticCode::DependencyMissing
                    && issue.details.recovery.is_some()
                    && let Some(package) = issue.package.clone()
                    && !profile.installed.contains_key(&package)
                    && !profile.installation_lock.packages.contains_key(&package)
                    && !profile.installation_lock.source_pins.contains_key(&package)
                    && !draft.session.sources.contains_key(&package)
                    && draft.index.as_ref().and_then(|index| index.lookup(&package)).is_none()
                {
                    let has_options = !draft.optional.is_empty();
                    slot.pending = Some(Pending {
                        plan,
                        baseline: profile.clone(),
                        missing: Some(package.clone()),
                        draft,
                    });
                    Ok(Reply::SourceNeeded {
                        plan,
                        package,
                        has_options,
                        issue,
                    })
                } else {
                    Err(issue)
                }
            } else {
                let baseline = snapshot.profile().clone();
                solution
                    .and_then(|solution| manager.plan_installation(epoch, snapshot, solution))
                    .map(|review| {
                        if review.items.iter().any(|row| !row.optional.is_empty()) {
                            slot.pending = Some(Pending {
                                plan,
                                baseline,
                                missing: None,
                                draft,
                            });
                        }
                        Reply::Plan {
                            review: Box::new(review),
                        }
                    })
            }
        };
        notify(match &result {
            Ok(Reply::Plan { .. } | Reply::SourceNeeded { .. }) => Phase::AwaitingReview,
            Ok(_) => Phase::Cancelled,
            Err(_) => Phase::Failed,
        });
        result
    }
}

pub(crate) fn commit<T: ProjectLifecycle>(
    runtime: &ProductionRuntime<T>,
    plan: InstallPlanRef,
    approvals: Vec<PackageApproval>,
    native: Vec<NativeHelperTrust>,
    observer: Observer,
) -> ContractResult<ExtensionStatus> {
    let notify = |phase| observer(event(plan, phase, Default::default()));
    let manager = runtime.extensions();
    notify(Phase::Preparing);
    let result = manager
        .prepare_installation(plan, &approvals, &native)
        .and_then(|prepared| {
            notify(Phase::Activating);
            manager.commit_with_confirmation_notice(prepared, || notify(Phase::Confirming))
        });
    if result.is_err() {
        notify(Phase::Failed);
    }
    result
}
