//! Shared domain identifiers, cluster state models, and binary wire protocol for Glass.

pub mod domain;
pub mod ids;
pub mod wire;

pub use domain::{
    CapacitySnapshot, CredentialPayload, CredentialSecret, HostHeartbeat, HostRegistration,
    NodeStatus, ProxyLeaseInfo, ProxyPoolStats, ReleaseNotice, TaskAssignment, TaskErrorContext,
    TaskOutcome, TaskPayload, TaskResult, TaskStatus, TaskType, WorkerHeartbeat,
    WorkerRegistration,
};
pub use ids::{CredentialId, HostId, InvalidIdError, Source, TaskId, WorkerId};
pub use wire::{
    FRAME_FLAG_RAW, FRAME_FLAG_ZSTD, HostMessage, MasterMessage, ProxyLeaseGrant, ProxyLeaseReport,
    ProxyPoolEndpoint, ProxyReportOutcome, ScaleAction, WireError, decode_frame, encode_frame,
};

#[cfg(test)]
mod proptests;
