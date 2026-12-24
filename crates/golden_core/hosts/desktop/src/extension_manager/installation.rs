use super::*;
use crate::extension_releases::{DownloadLimits, DownloadProgress};
use golden_engine::extensions::{
    ExtensionStatus, InstallInput, InstallPlanPhase as Phase, InstallPlanRef, PackageApproval, WireCounter,
    native_helper::NativeHelperTrust,
};
use std::time::{SystemTime, UNIX_EPOCH};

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
    index: Option<OfficialIndex>,
    acquiring: Mutex<Option<(InstallPlanRef, tokio::sync::watch::Sender<bool>)>>,
}

impl Installations {
    pub fn new(index: Option<OfficialIndex>) -> Self {
        Self {
            index,
            acquiring: Mutex::new(None),
        }
    }

    pub fn catalog(&self) -> Reply {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Reply::OfficialCatalog {
            configured: self.index.is_some(),
            fresh: self.index.as_ref().is_some_and(|index| index.is_fresh(now)),
            releases: self.index.as_ref().map(OfficialIndex::listings).unwrap_or_default(),
        }
    }

    pub fn cancel<T: ProjectLifecycle>(
        &self,
        runtime: &ProductionRuntime<T>,
        plan: InstallPlanRef,
    ) -> ContractResult<Reply> {
        let slot = self.acquiring.lock().expect("installation acquisition poisoned");
        if let Some((active, stop)) = &*slot
            && *active == plan
        {
            stop.send_replace(true);
        } else {
            runtime.extensions().cancel_installation(plan)?;
        }
        Ok(Reply::Cancelled)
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
        mut session: ReleaseSession,
        observer: Observer,
    ) -> ContractResult<Reply> {
        let manager = runtime.extensions();
        let (epoch, snapshot) = manager.installation_snapshot()?;
        let plan = snapshot.reference(epoch);
        let stop = session.cancellation();
        let totals = session.progress();
        {
            let mut slot = self.acquiring.lock().expect("installation acquisition poisoned");
            if slot.is_some() {
                return Err(command_error(
                    DiagnosticCode::Busy,
                    "An installation is already resolving.",
                ));
            }
            *slot = Some((plan, stop.clone()));
        }
        let notify = |phase| {
            let progress = *totals.borrow();
            observer(event(plan, phase, progress));
        };
        let progress = observer.clone();
        session.observe(move |phase, totals| progress(event(plan, phase, totals)));
        notify(Phase::Resolving);
        let solve = || {
            let registry = runtime.extension_registry();
            let local = path
                .map(|path| {
                    notify(Phase::Verifying);
                    let file = std::fs::File::open(path)
                        .map_err(|error| command_error(DiagnosticCode::Unavailable, error.to_string()))?;
                    PackageArtifact::read(file, registry.description().archive_limits)
                })
                .transpose()?;
            let builtins: Vec<_> = registry.builtin_implementations().collect();
            let input = InstallInput {
                host: registry.description(),
                builtins: &builtins,
                profile: snapshot.profile(),
                installed: snapshot.artifacts(),
                target: &target,
                local: local.as_ref(),
                optional: &Default::default(),
                limits: Default::default(),
            };
            tokio::runtime::Handle::current().block_on(session.solve(input, self.index.as_ref()))
        };
        let solution = solve();
        // Transfer cancellation ownership under one lock so there is no gap
        // between the last network check and the engine retaining the review.
        let result = {
            let mut slot = self.acquiring.lock().expect("installation acquisition poisoned");
            *slot = None;
            if *stop.borrow() {
                Ok(Reply::Cancelled)
            } else {
                solution
                    .and_then(|solution| manager.plan_installation(epoch, snapshot, solution))
                    .map(|review| Reply::Plan {
                        review: Box::new(review),
                    })
            }
        };
        notify(match &result {
            Ok(Reply::Plan { .. }) => Phase::AwaitingReview,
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
