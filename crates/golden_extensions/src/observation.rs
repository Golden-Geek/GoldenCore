use std::collections::BTreeMap;

use golden_parameters::ParamValue;
use serde::Serialize;
use ts_rs::TS;

use crate::WireCounter;

/// Ordered event time within a project generation.
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectObservationTime {
    /// Full-width engine tick.
    pub tick: WireCounter,
    /// Stabilization pass within the tick.
    pub micro: u32,
    /// Order within the pass.
    pub seq: u32,
}

/// Values of the requested fields and the corresponding replay boundary.
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectObservationSnapshot {
    /// Project lifetime containing the observed target.
    pub project_generation: WireCounter,
    /// Document history state represented by these values.
    pub document_revision: WireCounter,
    /// Last event included in the capture.
    pub watermark: Option<ProjectObservationTime>,
    /// Exact typed values by declaration ID.
    pub values: BTreeMap<String, ParamValue>,
}

/// Direct source of a change, limited to identities within the subscription.
#[derive(Serialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProjectObservationSource {
    /// No producing node was recorded.
    Unattributed,
    /// The observed item produced the change.
    Target,
    /// A visible field produced the change.
    Field {
        /// Declaration ID of the visible field.
        field: String,
    },
    /// Another node produced the change.
    OtherNode,
}

/// One committed change to a subscribed field.
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectFieldChange {
    /// Order of the change in the project.
    pub at: ProjectObservationTime,
    /// Stable declaration ID of the changed field.
    pub field: String,
    /// Direct source within the granted scope.
    pub source: ProjectObservationSource,
    /// Previously committed value.
    pub old_value: ParamValue,
    /// Newly committed value.
    pub new_value: ParamValue,
}

/// Bounded, ordered page of matching committed changes.
#[derive(Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectObservationPage {
    /// Last scanned event, including events outside the filter.
    pub watermark: Option<ProjectObservationTime>,
    /// Another page was available at capture.
    pub has_more: bool,
    /// Matching changes in commit order.
    pub changes: Vec<ProjectFieldChange>,
}
