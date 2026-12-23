//! Lifecycle values stored as `TEXT`.

use serde::{Deserialize, Serialize};
use strum::{EnumString, IntoStaticStr, VariantNames};
use utoipa::ToSchema;

use crate::stored_as_text;

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    ToSchema,
    EnumString,
    IntoStaticStr,
    VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum BatchStatus {
    Received,
    Processed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SyncStatus {
    Processed,
    PartialFailed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum SyncJobStatus {
    Queued,
    Running,
    Processed,
    PartialFailed,
    Failed,
}

impl SyncJobStatus {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

impl From<SyncStatus> for SyncJobStatus {
    fn from(status: SyncStatus) -> Self {
        match status {
            SyncStatus::Processed => Self::Processed,
            SyncStatus::PartialFailed => Self::PartialFailed,
            SyncStatus::Failed => Self::Failed,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum ReplayJobStatus {
    Queued,
    Running,
    Completed,
    Failed,
}

/// The replay stages a job runs: raw records to projections, projections to derived steps, or both.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, EnumString, IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum ReplayScope {
    Projections,
    Derived,
    #[default]
    All,
}

impl ReplayScope {
    pub fn includes_projections(self) -> bool {
        matches!(self, Self::Projections | Self::All)
    }

    pub fn includes_derived(self) -> bool {
        matches!(self, Self::Derived | Self::All)
    }
}

/// Stored state of a connected provider account. The API reports a status derived from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, EnumString, IntoStaticStr)]
#[strum(serialize_all = "snake_case", const_into_str)]
pub enum AccountStatus {
    Connected,
    NeedsReauth,
    Disconnected,
}

stored_as_text!(BatchStatus, SyncStatus, SyncJobStatus, ReplayJobStatus, ReplayScope, AccountStatus);
