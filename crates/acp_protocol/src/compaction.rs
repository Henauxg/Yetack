use serde::Deserialize;
use strum::{Display, EnumString, IntoStaticStr, VariantArray};

use crate::content::Content;
use crate::ids::CompactionId;
use crate::open_word::OpenWord;
use crate::patch::{self, Patch};

/// The agent makes its conversation shorter. The first update of an id starts a compaction, and
/// the next ones change it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Compaction {
    #[serde(rename = "compactionId")]
    pub id: CompactionId,
    pub status: OpenWord<CompactionStatus>,
    /// The whole summary, in place of the pieces told so far.
    #[serde(default, deserialize_with = "patch::entries")]
    pub summary: Patch<Vec<Content>>,
    /// Why it failed, for people.
    #[serde(default)]
    pub error: Patch<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Display, EnumString, IntoStaticStr, VariantArray)]
#[strum(serialize_all = "snake_case")]
pub enum CompactionStatus {
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

/// A piece of a compaction's summary. It can be the first the agent tells of the compaction, and
/// can come after its end.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SummaryChunk {
    pub compaction_id: CompactionId,
    pub content: Content,
}
