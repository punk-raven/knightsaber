//! What an admin has changed about the prompts of the steps, and the prompts they wrote themselves.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write};

use knightsaber_engine::knowledge::Matcher;
use knightsaber_engine::{
    CUSTOM_PLACE, MAX_PROMPT_FINDINGS, MAX_PROMPT_PARTS, MAX_PROMPT_USD, Prompts, ReviewError,
    custom_wish,
};
use knightsaber_llm::{CallStep, PromptId};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::types::Json;
use sqlx::{PgConnection, PgTransaction};

use crate::draft::{self, Invalid, Refused, Thing, name_taken, state};
use crate::repos::{ChosenRepos, KnownRepo, count_beside};
use crate::settings::{Settings, SettingsStore, StepModels, store};
use crate::steps::{self, Switching};

/// How many custom prompts can be on at once for a repository. Each of them costs something in every review.
pub(crate) const MAX_ON: usize = 10;
pub(crate) const MAX_CUSTOM: usize = 50;
pub(crate) const MAX_TEXT_CHARS: usize = 16_000;

pub(crate) const PROMPT: Thing = Thing {
    one: "prompt",
    many: "prompts",
    most: MAX_CUSTOM,
    most_on: MAX_ON,
};

/// The limits of custom prompts, for the page.
pub(crate) fn limits() -> String {
    format!(
        "At most {MAX_ON} can be on for a repository. In one review, each reads up to {MAX_PROMPT_PARTS} parts of \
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
    /// Those that repositories have for themselves.
    pub versions: Vec<RepoVersion>,
    /// The steps whose prompt is only for the repository that these prompts were chosen for.
    pub of_repo: BTreeSet<CallStep>,
}

/// The prompt that a repository has for a step instead of the common one, with all that belongs to it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RepoVersion {
    pub repo_id: i64,
    /// Missing when knightsaber has not seen its name yet.
    pub repo: Option<String>,
    pub step: CallStep,
    /// Missing while it uses the default.
    pub text: Option<StepText>,
    pub models: StepModels,
    pub is_on: bool,
}

/// The text of a step that an admin has edited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StepText {
    /// All that the model is told.
    pub text: String,
    /// The SHA-256 of the default that it was made from.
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
    pub repos: ChosenRepos,
    /// Empty for all files.
    pub patterns: Vec<String>,
}

/// The names of the custom prompts of one review.
pub(crate) type PromptNames = HashMap<PromptId, String>;

/// Which prompts a review or a reading uses, for its log.
#[derive(Debug, Clone, Default)]
pub(crate) struct PromptsUsed {
    pub names: PromptNames,
    /// The steps with a prompt that is only for this repository.
    pub of_repo: BTreeSet<CallStep>,
}

impl OwnPrompts {
    /// Skips what cannot be read, so that the rest still works.
    pub fn read(steps: Vec<Value>, custom: Vec<Value>, versions: Vec<Value>) -> Self {
        #[derive(Deserialize)]
        struct StepRow {
            step: String,
            #[serde(flatten)]
            text: StepText,
        }
        #[derive(Deserialize)]
        struct VersionRow {
            repo_id: i64,
            repo: Option<String>,
            step: String,
            text: Option<String>,
            base: Option<String>,
            models: StepModels,
            is_on: bool,
        }
        let versions = versions.into_iter().filter_map(|row| {
            let row: VersionRow = readable(row)?;
            let text = row.text.zip(row.base);
            Some(RepoVersion {
                repo_id: row.repo_id,
                repo: row.repo,
                step: row.step.parse().ok()?,
                text: text.map(|(text, base)| StepText { text, base }),
                models: row.models,
                is_on: row.is_on,
            })
        });
        let steps = steps.into_iter().filter_map(|row| {
            let row: StepRow = readable(row)?;
            Some((row.step.parse().ok()?, row.text))
        });
        Self {
            steps: steps.collect(),
            custom: custom.into_iter().filter_map(readable).collect(),
            versions: versions.collect(),
            of_repo: BTreeSet::new(),
        }
    }

    /// The texts for the engine.
    pub fn texts(&self) -> Prompts {
        let texts = self.steps.iter();
        texts.map(|(step, own)| (*step, own.text.clone())).collect()
    }

    pub fn custom(&self, id: i64) -> Option<&CustomPrompt> {
        self.custom.iter().find(|prompt| prompt.id == id)
    }

    /// The prompt that a repository has for itself.
    pub fn version(&self, repo_id: i64, step: CallStep) -> Option<&RepoVersion> {
        let mut versions = self.versions.iter();
        versions.find(|version| version.repo_id == repo_id && version.step == step)
    }

    /// Those that are on.
    pub fn active(&self) -> impl Iterator<Item = &CustomPrompt> {
        self.custom.iter().filter(|prompt| prompt.is_on)
    }

    pub fn used(&self) -> PromptsUsed {
        let names = self.active();
        PromptsUsed {
            names: names
                .map(|prompt| (PromptId(prompt.id), prompt.name.clone()))
                .collect(),
            of_repo: self.of_repo.clone(),
        }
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
        draft::matcher(&self.patterns)
    }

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

fn default_text(step: CallStep) -> &'static str {
    steps::default_prompt(step).map_or("", |prompt| prompt.text)
}

/// Names the default of a step, to notice when this version comes with another one.
fn default_base(step: CallStep) -> String {
    hex::encode(Sha256::digest(default_text(step)))
}

/// Says in an error that the edited prompt of a step can be why it happened.
#[derive(Debug)]
pub(crate) struct EditedPrompts(Vec<&'static str>);

impl fmt::Display for EditedPrompts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0[..] {
            [one] => write!(formatter, "The prompt {one} was edited"),
            many => write!(formatter, "These prompts were edited: {}", many.join(", ")),
        }
    }
}

/// Turns the error of a model into one for a job. `steps` are those that may have failed.
pub(crate) fn explained(
    prompts: &Prompts,
    steps: &[CallStep],
    error: impl Into<ReviewError>,
) -> anyhow::Error {
    let error = error.into();
    let steps = steps.iter().copied();
    let edited: Vec<&str> = match &error {
        ReviewError::EditedPrompt(step) => vec![steps::name(*step)],
        ReviewError::Model(error) => steps
            .filter(|step| prompts.may_explain(*step, error))
            .map(steps::name)
            .collect(),
        ReviewError::NothingToReview => Vec::new(),
    };
    if edited.is_empty() {
        return error.into();
    }
    anyhow::Error::from(error).context(EditedPrompts(edited))
}

/// Says what a review went without, because a step gave no usable answer.
pub(crate) fn without(step: CallStep, prompts: &Prompts) -> String {
    let missing = match step {
        CallStep::Verify => "Findings were not checked",
        CallStep::Sort => "The findings were not sorted",
        CallStep::DoubtMustFix => "Not every \"Must fix\" label was checked again",
        _ => "There is no summary",
    };
    let mut text = format!("{missing}, because the model gave no usable answer.");
    if prompts.is_edited(step) {
        let _ = write!(text, " The prompt {} was edited.", steps::name(step));
    }
    text
}

impl Settings {
    /// What counts in one repository. Its own version of a prompt wins as a whole over the common
    /// one. This is the only place that decides it, and the result is never saved.
    #[must_use]
    pub(crate) fn in_repo(mut self, repo_id: i64) -> Self {
        let versions = std::mem::take(&mut self.prompts.versions);
        for version in versions.into_iter().filter(|own| own.repo_id == repo_id) {
            let step = version.step;
            self.switch(step, version.is_on);
            self.models.insert(step, version.models);
            match version.text {
                Some(text) => self.prompts.steps.insert(step, text),
                None => self.prompts.steps.remove(&step),
            };
            self.prompts.of_repo.insert(step);
        }
        self.prompts
            .custom
            .retain(|prompt| prompt.repos.includes(repo_id));
        self
    }

    /// The version of a prompt for one repository, or the common one without a repository.
    pub(crate) fn version_state(&self, repo_id: Option<i64>, step: CallStep) -> String {
        match repo_id {
            None => self.step_state(step),
            Some(repo_id) => {
                let version = self.prompts.version(repo_id, step);
                state(&version.map(|version| (&version.text, &version.models)))
            }
        }
    }

    /// The prompt of a step as it is now.
    pub(crate) fn step_text(&self, step: CallStep) -> String {
        match self.prompts.steps.get(&step) {
            Some(own) => own.text.clone(),
            None => default_text(step).to_owned(),
        }
    }

    /// Like [`CustomPrompt::state`], for the prompt of a step.
    fn step_state(&self, step: CallStep) -> String {
        state(&(self.prompts.steps.get(&step), self.models(step)))
    }

    /// Whether this version comes with another text than the one that was edited.
    pub(crate) fn has_new_default(&self, step: CallStep) -> bool {
        let own = self.prompts.steps.get(&step);
        own.is_some_and(|own| own.base != default_base(step))
    }
}

/// Reads the text of a prompt from a form.
pub(crate) fn read_text(text: &str) -> Result<String, Invalid> {
    draft::read_text(text, MAX_TEXT_CHARS, "Write what the model should do.")
}

/// What the form of a custom prompt says, once it is known to make sense.
#[derive(Debug, Clone)]
pub(crate) struct Draft {
    name: String,
    text: String,
    models: StepModels,
    repos: ChosenRepos,
    patterns: Vec<String>,
}

impl Draft {
    pub fn repos(&self) -> &ChosenRepos {
        &self.repos
    }

    pub fn read(
        name: &str,
        text: &str,
        models: StepModels,
        repos: ChosenRepos,
        patterns: &[String],
    ) -> Result<Self, Invalid> {
        let name = draft::read_name(name)?;
        let patterns = draft::read_patterns(patterns)?;
        let text = read_text(text)?;
        if text.contains(CUSTOM_PLACE) || custom_wish(&text).is_some_and(str::is_empty) {
            return Err(Invalid::NoWish);
        }
        Ok(Self {
            name,
            text,
            models,
            repos,
            patterns,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DefaultChoice {
    /// Drops the own text.
    Take,
    /// Keeps the own text, and does not mention the new default any more.
    Keep,
}

/// `seen` is the state that the form was made from. With a `repo`, it is about the version of that
/// repository, and else about the common one.
impl SettingsStore {
    pub(crate) async fn save_step(
        &self,
        step: CallStep,
        repo: Option<&KnownRepo>,
        seen: &str,
        edit: StepEdit,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, mut settings) = self.lock().await?;
        if settings.version_state(repo.map(|repo| repo.repo_id), step) != seen {
            return Ok(Err(Refused::Changed));
        }
        let common = settings.prompts.steps.get(&step);
        let Some(repo) = repo else {
            let text = edited(edit.text, step, common);
            match edit.models {
                Some(models) if edit.is_shared => settings.share_models(step, models),
                Some(models) if *settings.models(step) != models => {
                    settings.models.insert(step, models);
                }
                _ => {}
            }
            store(&mut *transaction, &settings).await?;
            store_common(&mut transaction, step, text).await?;
            transaction.commit().await?;
            return Ok(Ok(()));
        };
        let version = settings.prompts.version(repo.repo_id, step);
        // A new one is made from what counted until now.
        let before = version.map_or(common, |version| version.text.as_ref());
        let version = RepoVersion {
            repo_id: repo.repo_id,
            repo: None,
            step,
            text: edited(edit.text, step, before),
            models: match (edit.models, version) {
                (Some(models), _) => models,
                (None, Some(version)) => version.models.clone(),
                (None, None) => settings.models(step).clone(),
            },
            is_on: version.map_or(settings.is_on(step), |version| version.is_on),
        };
        store_version(&mut transaction, repo.installation_id, &version).await?;
        transaction.commit().await?;
        Ok(Ok(()))
    }

    pub(crate) async fn choose_default(
        &self,
        step: CallStep,
        repo: Option<&KnownRepo>,
        seen: &str,
        choice: DefaultChoice,
    ) -> sqlx::Result<Result<(), Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        if settings.version_state(repo.map(|repo| repo.repo_id), step) != seen {
            return Ok(Err(Refused::Changed));
        }
        let chosen = |own: Option<&StepText>| match choice {
            DefaultChoice::Take => None,
            DefaultChoice::Keep => own.map(|own| StepText {
                text: own.text.clone(),
                base: default_base(step),
            }),
        };
        if let Some(repo) = repo {
            let Some(version) = settings.prompts.version(repo.repo_id, step) else {
                return Ok(Err(Refused::Changed));
            };
            let version = RepoVersion {
                text: chosen(version.text.as_ref()),
                ..version.clone()
            };
            store_version(&mut transaction, repo.installation_id, &version).await?;
        } else {
            let text = chosen(settings.prompts.steps.get(&step));
            store_common(&mut transaction, step, text).await?;
        }
        transaction.commit().await?;
        Ok(Ok(()))
    }

    /// Switches the version of a repository. A step that is always on stays on.
    pub(crate) async fn switch_version(
        &self,
        step: CallStep,
        repo_id: i64,
        is_on: bool,
    ) -> sqlx::Result<()> {
        if matches!(steps::switching(step), Switching::Never(_)) {
            return Ok(());
        }
        sqlx::query("UPDATE repo_prompts SET is_on = $3 WHERE repo_id = $1 AND step = $2")
            .bind(repo_id)
            .bind(step.name())
            .bind(is_on)
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Lets the common version count again.
    pub(crate) async fn delete_version(&self, step: CallStep, repo_id: i64) -> sqlx::Result<()> {
        sqlx::query("DELETE FROM repo_prompts WHERE repo_id = $1 AND step = $2")
            .bind(repo_id)
            .bind(step.name())
            .execute(self.pool())
            .await?;
        Ok(())
    }

    /// Stores a new prompt and returns its number and whether it is on. It is off when too many are
    /// on already.
    pub(crate) async fn add_custom(
        &self,
        draft: &Draft,
    ) -> sqlx::Result<Result<(i64, bool), Refused>> {
        let (mut transaction, settings) = self.lock().await?;
        if settings.prompts.custom.len() >= MAX_CUSTOM {
            return Ok(Err(Refused::TooMany));
        }
        let is_on = has_room(&mut transaction, &draft.repos, None).await?;
        let added = sqlx::query_scalar(
            "INSERT INTO custom_prompts (name, text, models, repos, patterns, is_on)
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        )
        .bind(&draft.name)
        .bind(&draft.text)
        .bind(Json(&draft.models))
        .bind(Json(&draft.repos))
        .bind(&draft.patterns)
        .bind(is_on)
        .fetch_one(&mut *transaction)
        .await;
        let id = match name_taken(added)? {
            Ok(id) => id,
            Err(taken) => return Ok(Err(taken)),
        };
        transaction.commit().await?;
        Ok(Ok((id, is_on)))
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
        // It can come to a repository where too many are on already.
        if stored.is_on && !has_room(&mut transaction, &draft.repos, Some(id)).await? {
            return Ok(Err(Refused::TooManyOn));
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
        if let Err(taken) = name_taken(saved)? {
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
        let Some(stored) = settings.prompts.custom(id) else {
            return Ok(Err(Refused::Gone));
        };
        if is_on && stored.repos.are_gone() {
            return Ok(Err(Refused::ReposGone));
        }
        if is_on && !has_room(&mut transaction, &stored.repos, Some(id)).await? {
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

/// Whether one more custom prompt can be on, besides the `except`ed one.
async fn has_room(
    transaction: &mut PgTransaction<'_>,
    repos: &ChosenRepos,
    except: Option<i64>,
) -> sqlx::Result<bool> {
    let on = count_beside(transaction, "custom_prompts", "is_on", repos, except).await?;
    Ok(on < MAX_ON)
}

/// What to keep of a text from the form. Nothing when it is the default. An edit of an edit still
/// comes from the default that the first one was made from.
fn edited(text: String, step: CallStep, before: Option<&StepText>) -> Option<StepText> {
    if text == default_text(step) {
        return None;
    }
    let base = before.map_or_else(|| default_base(step), |before| before.base.clone());
    Some(StepText { text, base })
}

async fn store_common(
    connection: &mut PgConnection,
    step: CallStep,
    text: Option<StepText>,
) -> sqlx::Result<()> {
    let query = match text {
        None => sqlx::query("DELETE FROM step_prompts WHERE step = $1").bind(step.name()),
        Some(StepText { text, base }) => sqlx::query(
            "INSERT INTO step_prompts (step, text, base) VALUES ($1, $2, $3)
             ON CONFLICT (step) DO UPDATE
             SET text = excluded.text, base = excluded.base, updated_at = now()",
        )
        .bind(step.name())
        .bind(text)
        .bind(base),
    };
    query.execute(connection).await?;
    Ok(())
}

async fn store_version(
    connection: &mut PgConnection,
    installation_id: i64,
    version: &RepoVersion,
) -> sqlx::Result<()> {
    let text = version.text.as_ref();
    sqlx::query(
        "INSERT INTO repo_prompts (repo_id, installation_id, step, text, base, models, is_on)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (repo_id, step) DO UPDATE
         SET text = excluded.text, base = excluded.base, models = excluded.models,
             is_on = excluded.is_on, updated_at = now()",
    )
    .bind(version.repo_id)
    .bind(installation_id)
    .bind(version.step.name())
    .bind(text.map(|own| &own.text))
    .bind(text.map(|own| &own.base))
    .bind(Json(&version.models))
    .bind(version.is_on)
    .execute(connection)
    .await?;
    Ok(())
}
