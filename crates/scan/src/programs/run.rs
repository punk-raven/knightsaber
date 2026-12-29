//! Runs a program that somebody else wrote on files that nobody trusts.

use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, kill_process_group, setpriority_pgrp, waitid,
};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::time::{sleep, timeout};

use super::room::Room;

/// Behind everything else on the machine.
const LOWEST_PRIORITY: i32 = 19;

#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub time: Duration,
    pub output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            time: Duration::from_secs(90),
            output_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Error)]
pub(super) enum RunError {
    #[error("it could not run: {0}")]
    Broken(#[from] io::Error),
    #[error("it took too long")]
    TooSlow,
    #[error("its answer was too long")]
    TooMuchOutput,
}

/// Returns what the program writes, whatever its exit code is. What it logs is thrown away, because
/// it can quote the files.
///
/// It gets no shell and nothing from the environment of the server, which holds keys. All that it
/// started ends with this call, also when the caller stops waiting.
pub(super) async fn run(
    program: &Path,
    args: Vec<OsString>,
    env: &[(&str, &str)],
    room: &Room,
    limits: Limits,
) -> Result<Vec<u8>, RunError> {
    let work = room.work();
    let mut child = Command::new(program)
        .args(args)
        .env_clear()
        .env("HOME", &work)
        .env("TMPDIR", &work)
        .envs(env.iter().copied())
        .current_dir(&work)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()?;
    let mut group = Group::of(child.id());
    let output = child.stdout.take();
    let answer = async {
        let mut answer = Vec::new();
        if let Some(output) = output {
            let most = limits.output_bytes as u64 + 1;
            output.take(most).read_to_end(&mut answer).await?;
        }
        if answer.len() > limits.output_bytes {
            return Err(RunError::TooMuchOutput);
        }
        group.end().await?;
        child.wait().await?;
        Ok(answer)
    };
    timeout(limits.time, answer)
        .await
        .unwrap_or(Err(RunError::TooSlow))
}

/// The program and everything that it started. Killed when dropped.
struct Group(Option<Pid>);

impl Group {
    fn of(id: Option<u32>) -> Self {
        let id = id.and_then(|id| i32::try_from(id).ok());
        let group = id.and_then(Pid::from_raw);
        // Without a group, this would slow down the server itself.
        if group.is_some()
            && let Err(error) = setpriority_pgrp(group, LOWEST_PRIORITY)
        {
            tracing::warn!(%error, "a scanner runs with the usual priority");
        }
        Self(group)
    }

    /// Waits until the program has ended by itself, and stops what it left behind. Its number is
    /// still taken then, because nobody has asked for its exit code. Later it can belong to
    /// somebody else.
    async fn end(&mut self) -> io::Result<()> {
        const LOOK_AGAIN: Duration = Duration::from_millis(5);
        let Some(program) = self.0 else {
            return Ok(());
        };
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        while waitid(WaitId::Pid(program), options)?.is_none() {
            sleep(LOOK_AGAIN).await;
        }
        self.kill();
        Ok(())
    }

    fn kill(&mut self) {
        if let Some(group) = self.0.take() {
            // It fails when everything has ended already.
            let _ = kill_process_group(group, Signal::KILL);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.kill();
    }
}
