//! The written rules of the repositories: reading them, keeping what the admin decided about them,
//! and handing the confirmed ones to reviews, together with what the admin wrote themselves.

mod freshness;
mod own;
mod reader;
mod store;

pub(crate) use freshness::{Known, knowledge_for_review};
pub(crate) use own::{KNOWLEDGE, KnowledgeDraft, MAX_TEXT_CHARS, OwnKind, OwnKnowledge};
pub(crate) use reader::Reader;
pub(crate) use store::{
    Answer, Bulk, Decision, KnowledgeStore, Paused, Reading, ReadingStatus, Reason, StoredRule,
    allowable_files,
};
