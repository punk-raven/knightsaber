//! The rules of the repositories: reading the written ones, looking for unwritten ones, keeping what the admin decided about them,
//! and handing the confirmed ones to reviews, together with what the admin wrote themselves.

mod freshness;
mod guides;
mod numbers;
mod own;
mod reader;
mod store;
mod unwritten;

pub(crate) use freshness::{Known, knowledge_for_review};
pub(crate) use guides::{GuideDraft, GuideProblem, Looked, StoredGuide};
pub(crate) use numbers::{COUNTED_DAYS, Numbers, file_key};
pub(crate) use own::{KNOWLEDGE, KnowledgeDraft, MAX_TEXT_CHARS, OwnKind, OwnKnowledge, Stale};
pub(crate) use reader::Reader;
pub(crate) use store::{
    Answer, Bulk, Decision, KnowledgeStore, Paused, Reading, ReadingKind, ReadingStatus, Readings,
    Reason, StoredRule, allowable_files,
};
pub(crate) use unwritten::SuggestedRule;
