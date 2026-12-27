//! Keeps text from the inside of a panic out of the log.

use std::panic::{self, Location};

use tokio::task::JoinError;

/// Makes every panic of this process log only where it happened. Its message can quote what the
/// code was working on, such as a file with a secret in it.
pub fn hide_panic_messages() {
    panic::set_hook(Box::new(|info| {
        let place = info.location().map(Location::to_string);
        let thread = std::thread::current();
        tracing::error!(
            place = place.as_deref().unwrap_or("unknown"),
            thread = thread.name().unwrap_or("unnamed"),
            "a part of the program crashed"
        );
    }));
}

/// How a task ended that gave no result. It leaves out what a panic said, which [`JoinError`] quotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TaskEnd {
    #[error("a part of the program crashed")]
    Crashed,
    #[error("a part of the program was stopped")]
    Stopped,
}

pub(crate) fn without_message(error: &JoinError) -> TaskEnd {
    if error.is_panic() {
        TaskEnd::Crashed
    } else {
        TaskEnd::Stopped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_end_of_a_task_is_told_without_its_message() {
        let crashed = tokio::spawn(async { panic!("quoted text") });
        let error = crashed.await.unwrap_err();
        assert!(error.to_string().contains("quoted text"));
        assert_eq!(without_message(&error), TaskEnd::Crashed);
        let stopped = tokio::spawn(std::future::pending::<()>());
        stopped.abort();
        assert_eq!(
            without_message(&stopped.await.unwrap_err()),
            TaskEnd::Stopped
        );
    }
}
