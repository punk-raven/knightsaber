//! The written rules of the repositories: reading them, keeping what the admin decided about them,
//! and handing the confirmed ones to reviews.

mod freshness;
mod reader;
mod store;

pub(crate) use freshness::rules_for_review;
pub(crate) use reader::Reader;
pub(crate) use store::{
    Answer, Bulk, Decision, KnowledgeStore, KnownRepo, Paused, Reading, ReadingStatus, Reason,
    StoredRule, allowable_files,
};
