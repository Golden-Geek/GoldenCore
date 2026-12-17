use super::*;
use crate::application::ExtensionGestureOwner;
use std::sync::atomic::AtomicBool;

/// Lifetime of a UI connection. Hosts close it when the physical connection ends.
/// Clones identify the same lifetime; a replacement connection gets a fresh lease.
#[derive(Clone)]
pub struct UiClientLease {
    client_instance_id: Option<String>,
    closed: Arc<AtomicBool>,
}

impl UiClientLease {
    /// Creates an independent connection lifetime, optionally sharing a browser identity.
    pub fn new(client_instance_id: Option<&str>) -> Self {
        Self {
            client_instance_id: client_instance_id.map(str::to_owned),
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Binds handshake identity while preserving the physical connection's close signal.
    pub fn with_client_instance_id(&self, client_instance_id: &str) -> Self {
        Self {
            client_instance_id: Some(client_instance_id.to_owned()),
            closed: self.closed.clone(),
        }
    }

    /// Fences queued requests without needing admission to the actor queue.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Returns whether the host has closed this connection.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Stable browser identity, when supplied by the client handshake.
    pub fn client_instance_id(&self) -> Option<&str> {
        self.client_instance_id.as_deref()
    }

    /// Compares the physical connection and its bound workbench identity.
    pub fn same_connection(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.closed, &other.closed) && self.client_instance_id == other.client_instance_id
    }
}

pub(super) struct UiSessionLease {
    lease: UiClientLease,
    edit_id: String,
    extension: Option<Arc<ExtensionGestureOwner>>,
}

impl UiSessionLease {
    fn matches<T: Node>(&self, engine: &Engine<T>) -> bool {
        engine.active_edit_session_origin() == Some(crate::edit::EditOrigin::Ui)
            && engine.active_edit_session_id() == Some(self.edit_id.as_str())
            && engine.active_edit_session_ui_client_instance_id() == self.lease.client_instance_id()
    }
}

impl<T: Node> ProductionState<T> {
    /// A handshake ends any anonymous edit before named requests use the same connection.
    pub(crate) fn release_rebound_ui_session(&mut self, client: Option<&UiClientLease>) -> bool {
        let Some((owner, client)) = self.ui_session_lease.as_ref().zip(client) else {
            return false;
        };
        if owner.extension.is_some()
            || !Arc::ptr_eq(&owner.lease.closed, &client.closed)
            || owner.lease.client_instance_id() == client.client_instance_id()
        {
            return false;
        }
        let owner = self.ui_session_lease.take().expect("rebound session owner");
        self.engine
            .finish_ui_edit_session(owner.lease.client_instance_id(), &owner.edit_id)
    }

    /// The next actor operation observes closure even when the queue was previously full.
    pub(crate) fn release_closed_ui_session(&mut self) -> bool {
        let Some(owner) = &self.ui_session_lease else {
            return false;
        };
        // Live connections cost one atomic read per actor turn; compare identifiers
        // only when releasing a closed lifetime.
        if !owner.lease.is_closed()
            && owner
                .extension
                .as_ref()
                .is_none_or(|extension| extension.is_live(&self.engine, self.project_generation()))
        {
            return false;
        }
        if !owner.matches(&self.engine) {
            self.ui_session_lease = None;
            return false;
        }
        let owner = self.ui_session_lease.take().expect("closed session owner");
        self.engine
            .finish_ui_edit_session(owner.lease.client_instance_id(), &owner.edit_id)
    }

    pub(crate) fn has_extension_ui_session(&self) -> bool {
        self.ui_session_lease
            .as_ref()
            .is_some_and(|session| session.extension.is_some() && session.matches(&self.engine))
    }

    pub(crate) fn has_viewport_ui_session(&self) -> bool {
        self.ui_session_lease.as_ref().is_some_and(|session| {
            session.extension.as_ref().is_some_and(|owner| owner.viewport.is_some()) && session.matches(&self.engine)
        })
    }

    pub(crate) fn viewport_gesture(
        &self,
        client: &UiClientLease,
        gesture: uuid::Uuid,
    ) -> Option<Arc<ExtensionGestureOwner>> {
        let session = self.ui_session_lease.as_ref()?;
        if !Arc::ptr_eq(&session.lease.closed, &client.closed)
            || session.lease.client_instance_id() != client.client_instance_id()
            || !session.matches(&self.engine)
        {
            return None;
        }
        let owner = session.extension.as_ref()?;
        owner.viewport.as_ref().filter(|binding| binding.gesture == gesture)?;
        Some(owner.clone())
    }

    pub(crate) fn owns_extension_ui_session(&self, owner: &Arc<ExtensionGestureOwner>) -> bool {
        self.ui_session_lease.as_ref().is_some_and(|session| {
            session
                .extension
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, owner))
                && session.matches(&self.engine)
        })
    }

    pub(crate) fn track_extension_ui_session(&mut self, lease: &UiClientLease, owner: Arc<ExtensionGestureOwner>) {
        self.track_ui_session_lease(Some(lease), true);
        self.ui_session_lease
            .as_mut()
            .expect("begun extension UI session")
            .extension = Some(owner);
    }

    pub(crate) fn finish_extension_ui_session(&mut self) -> bool {
        if self.has_extension_ui_session() {
            let owner = self.ui_session_lease.take().expect("active extension UI session");
            return self
                .engine
                .finish_ui_edit_session(owner.lease.client_instance_id(), &owner.edit_id);
        }
        false
    }

    pub(crate) fn track_ui_session_lease(&mut self, lease: Option<&UiClientLease>, began: bool) {
        if self
            .ui_session_lease
            .as_ref()
            .is_some_and(|owner| !owner.matches(&self.engine))
        {
            self.ui_session_lease = None;
        }
        if began
            && self.ui_session_lease.is_none()
            && let Some(lease) = lease
            && self.engine.active_edit_session_origin() == Some(crate::edit::EditOrigin::Ui)
            && self.engine.active_edit_session_ui_client_instance_id() == lease.client_instance_id()
            && let Some(edit_id) = self.engine.active_edit_session_id()
        {
            self.ui_session_lease = Some(UiSessionLease {
                lease: lease.clone(),
                edit_id: edit_id.to_owned(),
                extension: None,
            });
        }
    }
}
