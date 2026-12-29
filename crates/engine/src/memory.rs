use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use knightsaber_llm::{CallId, Completion};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::review::Candidates;

/// What the finder answered to each question. A review that is tried again with the same memory
/// pays only for questions that are new. It quotes code.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FinderMemory(Mutex<HashMap<String, Completion<Candidates>>>);

impl FinderMemory {
    pub(crate) fn recall(&self, system: &str, question: &str) -> Option<Completion<Candidates>> {
        let answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.get(&id(system, question)).cloned()
    }

    pub(crate) fn keep(&self, system: &str, question: &str, answer: &Completion<Candidates>) {
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.insert(id(system, question), answer.clone());
    }

    /// Lets a later try ask again what this call answered.
    pub(crate) fn forget(&self, call: CallId) {
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.retain(|_, answer| answer.call != Some(call));
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        let answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.is_empty()
    }
}

/// The same question to a step that is told something else gets another answer.
pub(crate) fn id(system: &str, question: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(system);
    hash.update([0]);
    hash.update(question);
    hex::encode(hash.finalize())
}
