//! What an admin has changed about the prompts of the steps, and the prompts they wrote themselves.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use knightsaber_engine::knowledge::{Matcher, Scope, is_valid_glob};
use knightsaber_engine::{MAX_PROMPT_FINDINGS, MAX_PROMPT_PARTS, MAX_PROMPT_USD, Prompts};
use knightsaber_llm::{CallStep, PromptId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::types::Json;

use crate::settings::{Settings, SettingsStore, StepModels, store};
use crate::steps;

/// How many custom prompts can be on at once. Each of them costs something in every review.
pub(crate) const MAX_ON: usize = 10;
pub(crate) const MAX_CUSTOM: usize = 50;
pub(crate) const MAX_TEXT_CHARS: usize = 8_000;
pub(crate) const MAX_NAME_CHARS: usize = 60;
const MAX_PATTERNS: usize = 20;
const MAX_REPOS: usize = 50;

/// The limits of custom prompts, for the page.
pub(crate) fn limits() -> String {
    format!(
        "At most {MAX_ON} can be on. In one review, each reads up to {MAX_PROMPT_PARTS} parts of \
         the change, reports up to {MAX_PROMPT_FINDINGS} findings and costs up to \
         ${MAX_PROMPT_USD:.0}."
    )
}

/// All of it, read together with the settings.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct OwnPrompts {
    pub steps: BTreeMap<CallStep, StepText>,
    /// In the order in which they were created.
    pub custom: Vec<CustomPrompt>,
}

/// The text of a step that an admin has edited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StepText {
    pub text: String,
    /// The default that it was made from.
    pub base: String,
}

/// An extra look at every change in its scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CustomPrompt {
    pub id: i64,
    pub name: String,
    pub text: String,
    pub models: StepModels,
    pub is_on: bool,
    /// Empty for all.
    pub repos: Vec<RepoRef>,
    /// Empty for all files.
    pub patterns: Vec<String>,
}

/// A repository with the name it had when it was chosen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RepoRef {
    pub id: i64,
    pub name: String,
}

/// The names of the custom prompts of one review.
pub(crate) type PromptNames = HashMap<PromptId, String>;

impl OwnPrompts {
    /// Skips what cannot be read, so that the rest still works.
    pub fn read(steps: Vec<Value>, custom: Vec<Value>) -> Self {
        #[derive(Deserialize)]
        struct StepRow {
            step: String,
            #[serde(flatten)]
            text: StepText,
        }
        let steps = steps.into_iter().filter_map(|row| {
            let row: StepRow = readable(row)?;
            Some((row.step.parse().ok()?, row.text))
        });
        Self {
            steps: steps.collect(),
            custom: custom.into_iter().filter_map(readable).collect(),
        }
    }

    /// The texts for the engine, which adds the parts that always stay.
    pub fn texts(&self) -> Prompts {
        let texts = self.steps.iter();
        texts.map(|(step, own)| (*step, own.text.clone())).collect()
    }

    pub fn custom(&self, id: i64) -> Option<&CustomPrompt> {
        self.custom.iter().find(|prompt| prompt.id == id)
    }

    /// Lists those that look at the changes of a repository.
    pub fn active_in(&self, repo_id: i64) -> impl Iterator<Item = &CustomPrompt> {
        self.custom.iter().filter(move |prompt| {
            let mut repos = prompt.repos.iter();
            prompt.is_on && (prompt.repos.is_empty() || repos.any(|repo| repo.id == repo_id))
        })
    }

    fn count_on(&self) -> usize {
        self.custom.iter().filter(|prompt| prompt.is_on).count()
    }
}

fn readable<T: for<'de> Deserialize<'de>>(row: Value) -> Option<T> {
    serde_json::from_value(row)
        .inspect_err(
            |error| tracing::error!(%error, "a stored prompt is unreadable, going on without it"),
        )
        .ok()
}

impl CustomPrompt {
    pub fn files(&self) -> Option<Matcher> {
        let scope = Scope {
            globs: self.patterns.clone(),
            ..Scope::default()
        };
        scope
            .matcher()
            .inspect_err(
                |error| tracing::error!(%error, id = self.id, "a prompt has a wrong pattern"),
            )
            .ok()
    }

    /// Names one state of what the form can change, so that a form that shows an older one is noticed.
    pub fn state(&self) -> String {
        state(&(
            &self.name,
            &self.text,
            &self.models,
            &self.repos,
            &self.patterns,
        ))
    }
}

fn state(shown: &impl Serialize) -> String {
    let shown = serde_json::to_vec(shown).unwrap_or_default();
    let mut state = hex::encode(Sha256::digest(shown));
    state.truncate(16);
    state
}

fn default_text(step: CallStep) -> String {
    let default = steps::default_prompt(step);
    default.map(|prompt| prompt.guidance()).unwrap_or_default()
}

impl Settings {
    /// The part of the prompt of a step that can be edited, as it is now.
    pub(crate) fn step_text(&self, step: CallStep) -> String {
        match self.prompts.steps.get(&step) {
            Some(own) => own.text.clone(),
            None => default_text(step),
        }
    }

    /// Like [`CustomPrompt::state`], for the prompt of a step.
    pub(crate) fn step_state(&self, step: CallStep) -> String {
        state(&(self.prompts.steps.get(&step), self.models(step)))
    }

    /// Whether this version comes with another text than the one that was edited.
    pub(crate) fn has_new_default(&self, step: CallStep) -> bool {
        let own = self.prompts.steps.get(&step);
        own.is_some_and(|own| own.base != default_text(step))
    }
}

/// Why nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    /// Someone else has saved it since the form was opened.
    Changed,
    Gone,
    NameTaken,
    TooMany,
    TooManyOn,
}

impl fmt::Display for Refused {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed => formatter.write_str(
                "Someone else changed this prompt since you opened it. Your text is still here. \
                 Save again to replace theirs.",
            ),
            Self::Gone => formatter.write_str(
                "Someone else deleted this prompt. Your text is still here. Save it as a new one.",
            ),
            Self::NameTaken => formatter.write_str("Another prompt has this name already."),
            Self::TooMany => write!(
                formatter,
                "There are {MAX_CUSTOM} prompts already. Delete one first."
            ),
            Self::TooManyOn => write!(
                formatter,
                "At most {MAX_ON} prompts can be on. Switch one off first."
            ),
        }
    }
}

/// Why a form cannot be saved as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InvalidPrompt {
    NoName,
    LongName,
    NoText,
    LongText(usize),
    UnknownRepo(String),
    TooManyRepos,
    BadPattern(String),
    TooManyPatterns,
}

impl fmt::Display for InvalidPrompt {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoName => formatter.write_str("Enter a name."),
            Self::LongName => write!(
                formatter,
                "The name can have at most {MAX_NAME_CHARS} characters."
            ),
            Self::NoText => formatter.write_str("Write what the model should do."),
            Self::LongText(chars) => write!(
                formatter,
                "The text has {chars} characters. At most {MAX_TEXT_CHARS} are allowed."
            ),
            Self::UnknownRepo(name) => {
                write!(formatter, "Knightsaber is not installed on {name}.")
            }
            Self::TooManyRepos => write!(
                formatter,
                "Choose at most {MAX_REPOS} repositories, or none for all."
            ),
            Self::BadPattern(pattern) => {
                write!(formatter, "{pattern} is not a folder or file pattern.")
            }
            Self::TooManyPatterns => {
                write!(
                    formatter,
                    "Choose at most {MAX_PATTERNS} folders or patterns."
                )
            }
        }
    }
}

/// Reads a text from a form. Browsers send other line ends than they show.
pub(crate) fn read_text(text: &str) -> Result<String, InvalidPrompt> {
    let text = text.replace("\r\n", "\n").replace('\0', "");
    let text = text.trim();
    match text.chars().count() {
        0 => Err(InvalidPrompt::NoText),
        chars if chars > MAX_TEXT_CHARS => Err(InvalidPrompt::LongText(chars)),
        _ => Ok(text.to_owned()),
    }
}

/// What the form of a custom prompt says, once it is known to make sense.
#[derive(Debug, Clone)]
pub(crate) struct Draft {
    name: String,
    text: String,
    models: StepModels,
    repos: Vec<RepoRef>,
    patterns: Vec<String>,
}

impl Draft {
    /// `known` are the repositories that can be chosen by name.
    pub fn read(
        name: &str,
        text: &str,
        models: StepModels,
        repos: &[String],
        patterns: &[String],
        known: &[RepoRef],
    ) -> Result<Self, InvalidPrompt> {
        let name: Vec<&str> = name.split_whitespace().collect();
        let mut name = name.join(" ");
        name.retain(|character| !character.is_control());
        if name.is_empty() {
            return Err(InvalidPrompt::NoName);
        }
        if name.chars().count() > MAX_NAME_CHARS {
            return Err(InvalidPrompt::LongName);
        }
        let mut chosen: Vec<RepoRef> = Vec::new();
        for wanted in repos.iter().map(|repo| repo.trim()) {
            if wanted.is_empty() || chosen.iter().any(|repo| repo.name == wanted) {
                continue;
            }
            let mut known = known.iter();
            let repo = known.find(|repo| repo.name.eq_ignore_ascii_case(wanted));
            let repo = repo.ok_or_else(|| InvalidPrompt::UnknownRepo(wanted.to_owned()))?;
            chosen.push(repo.clone());
        }
        if chosen.len() > MAX_REPOS {
            return Err(InvalidPrompt::TooManyRepos);
        }
        let mut globs = Vec::new();
        for pattern in patterns.iter().filter(|pattern| !pattern.trim().is_empty()) {
            let pattern = pattern.trim().to_owned();
            if !is_valid_glob(&pattern) {
                return Err(InvalidPrompt::BadPattern(pattern));
            }
            if !globs.contains(&pattern) {
                globs.push(pattern);
            }
        }
        if globs.len() > MAX_PATTERNS {
            return Err(InvalidPrompt::TooManyPatterns);
        }
        Ok(Self {
            name,
            text: read_text(text)?,
            models,
            repos: chosen,
            patterns: globs,
        })
    }
}

/// What the form of a step can change.
#[derive(Debug, Clone)]
pub(crate) struct StepEdit {
    pub text: String,
    /// Missing when none was chosen, which leaves them as they are.
    pub models: Option<StepModels>,
    /// Uses the models for all steps with the same role.
    pub is_shared: bool,
}

/// What becomes of the text of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DefaultChoice {
    /// Drops the own text.
    Take,
    /// Keeps the own text, and does not mention the new default any more.
    Keep,
}

/// `seen` is the state that the form was made from.
impl SettingsStore {
    pub(crate) async fn save_step(
        &self,
        step: CallStep,
        seen: &str,
        edit: StepEdit,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, mut settings) = self.lock().await?;
        if settings.step_state(step) != seen {
            return Ok(Err(Refused::Changed));
        }
        match edit.models {
            Some(models) if edit.is_shared => settings.share_models(step, models),
            Some(models) if *settings.models(step) != models => {
                settings.models.insert(step, models);
            }
            _ => {}
        }
        store(&mut *transaction, &settings).await?;
        let default = default_text(step);
        if edit.text == default {
            sqlx::query("DELETE FROM step_prompts WHERE step = $1")
                .bind(step.name())
                .execute(&mut *transaction)
                .await?;
        } else {
            // An edit of an edit still comes from the default that the first one was made from.
            sqlx::query(
                "INSERT INTO step_prompts (step, text, base) VALUES ($1, $2, $3)
                 ON CONFLICT (step) DO UPDATE SET text = excluded.text, updated_at = now()",
            )
            .bind(step.name())
            .bind(edit.text)
            .bind(default)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub(crate) async fn choose_default(
        &self,
        step: CallStep,
        seen: &str,
        choice: DefaultChoice,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        if settings.step_state(step) != seen {
            return Ok(Err(Refused::Changed));
        }
        match choice {
            DefaultChoice::Take => {
                sqlx::query("DELETE FROM step_prompts WHERE step = $1").bind(step.name())
            }
            DefaultChoice::Keep => {
                sqlx::query("UPDATE step_prompts SET base = $2, updated_at = now() WHERE step = $1")
                    .bind(step.name())
                    .bind(default_text(step))
            }
        }
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Stores a new prompt and says whether it is on. It is off when too many are on already.
    pub(crate) async fn add_custom(&self, draft: &Draft) -> sqlx::Result<Result<bool, Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        if settings.prompts.custom.len() >= MAX_CUSTOM {
            return Ok(Err(Refused::TooMany));
        }
        let is_on = settings.prompts.count_on() < MAX_ON;
        let added = sqlx::query(
            "INSERT INTO custom_prompts (name, text, models, repos, patterns, is_on)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&draft.name)
        .bind(&draft.text)
        .bind(Json(&draft.models))
        .bind(Json(&draft.repos))
        .bind(&draft.patterns)
        .bind(is_on)
        .execute(&mut *transaction)
        .await;
        if let Some(taken) = name_taken(added)? {
            return Ok(Err(taken));
        }
        transaction.commit().await?;
        Ok(Ok(is_on))
    }

    pub(crate) async fn save_custom(
        &self,
        id: i64,
        seen: &str,
        draft: &Draft,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        let Some(stored) = settings.prompts.custom(id) else {
            return Ok(Err(Refused::Gone));
        };
        if stored.state() != seen {
            return Ok(Err(Refused::Changed));
        }
        let saved = sqlx::query(
            "UPDATE custom_prompts
             SET name = $2, text = $3, models = $4, repos = $5, patterns = $6, updated_at = now()
             WHERE id = $1",
        )
        .bind(id)
        .bind(&draft.name)
        .bind(&draft.text)
        .bind(Json(&draft.models))
        .bind(Json(&draft.repos))
        .bind(&draft.patterns)
        .execute(&mut *transaction)
        .await;
        if let Some(taken) = name_taken(saved)? {
            return Ok(Err(taken));
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub(crate) async fn switch_custom(
        &self,
        id: i64,
        is_on: bool,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        let prompts = &settings.prompts;
        let was_on = prompts.custom(id).is_some_and(|prompt| prompt.is_on);
        if is_on && !was_on && prompts.count_on() >= MAX_ON {
            return Ok(Err(Refused::TooManyOn));
        }
        sqlx::query("UPDATE custom_prompts SET is_on = $2 WHERE id = $1")
            .bind(id)
            .bind(is_on)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub(crate) async fn delete_custom(&self, id: i64) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM custom_prompts WHERE id = $1")
            .bind(id)
            .execute(self.pool())
            .await?;
        Ok(())
    }
}

fn name_taken<T>(result: sqlx::Result<T>) -> sqlx::Result<Option<Refused>> {
    match result {
        Ok(_) => Ok(None),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            Ok(Some(Refused::NameTaken))
        }
        Err(error) => Err(error),
    }
}
