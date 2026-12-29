//! Acts on pull requests as a GitHub App.

mod app;
mod archive;
mod compare;
mod elsewhere;
mod installation;
mod issues;
mod limited;
mod proposal;
mod pull_request;
mod registration;
#[cfg(feature = "test-util")]
pub mod test_util;
mod threads;
mod workflow;

pub use app::{GitHubApp, GitHubError, InstallationId, RepoClient, RepoName};
pub use archive::{ArchiveError, ArchiveLimits, ArchivedFile};
pub use compare::CommitChanges;
pub use elsewhere::{AboutRepo, DocumentAddress, DocumentPlace, Elsewhere, InvalidAddress};
pub use installation::{
    Installation, InstalledRepo, MergedPullRequest, OpenPullRequest, PostedComment,
};
pub use issues::{Issue, closing_references};
pub use limited::{BranchCommits, CommitPatches, LimitedReads, ReadError, ReadLimits};
pub use proposal::{Draft, Proposed, ProposedPull};
pub use pull_request::{
    Author, BranchFile, CheckConclusion, CheckRunId, CommentId, FolderEntry, LineComment, Merge,
    PatchFile, PullRequestInfo, ReviewComment, Versions,
};
pub use registration::{AppInfo, CreatedApp, DESCRIPTION, Manifest, fetch_created_app};
pub use threads::{CodeComment, FoundReply, REPLY_EVENT};
pub use workflow::{CiState, RunId, RunStatus, WorkflowClient, WorkflowRun, WorkflowStart};
