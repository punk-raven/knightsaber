//! The steps that ask a model, as people see them on the pages.

use knightsaber_engine::DefaultPrompt;
use knightsaber_llm::CallStep;

/// What a step belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepGroup {
    Reviews,
    Answers,
    Knowledge,
    Proofs,
}

/// Whether a step can be left out, and what that means in one short line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Switching {
    /// Why it is always on.
    Never(&'static str),
    /// What is missing while it is off.
    Allowed(&'static str),
}

impl StepGroup {
    pub const ALL: [Self; 4] = [Self::Reviews, Self::Answers, Self::Knowledge, Self::Proofs];

    pub fn of(step: CallStep) -> Self {
        let mut groups = Self::ALL.into_iter();
        let group = groups.find(|group| group.steps().contains(&step));
        group.unwrap_or(Self::Reviews)
    }

    /// Says on a badge what kind of prompt a step has.
    pub const fn kind(self) -> &'static str {
        match self {
            Self::Reviews => "Review",
            Self::Answers => "Answers",
            Self::Knowledge => "Knowledge",
            Self::Proofs => "Proof",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Reviews => "Reviews",
            Self::Answers => "Answers to comments",
            Self::Knowledge => "Knowledge",
            Self::Proofs => "Proofs",
        }
    }

    /// Its steps in the order in which they are usually asked.
    pub const fn steps(self) -> &'static [CallStep] {
        match self {
            Self::Reviews => &[
                CallStep::Find,
                CallStep::CheckGuides,
                CallStep::Verify,
                CallStep::Sort,
                CallStep::WeighFindings,
                CallStep::DoubtMustFix,
                CallStep::Summarize,
                CallStep::CheckTicket,
                CallStep::WeighRules,
                CallStep::CheckComments,
                CallStep::DoubtComments,
            ],
            Self::Answers => &[CallStep::AnswerComment, CallStep::DoubtAnswer],
            Self::Knowledge => &[
                CallStep::ExtractRules,
                CallStep::SearchRules,
                CallStep::JudgeRules,
                CallStep::DoubtBreaks,
                CallStep::FindUnwritten,
                CallStep::CheckUnwritten,
                CallStep::LearnFromComments,
            ],
            Self::Proofs => &[
                CallStep::PlanProof,
                CallStep::RepairProof,
                CallStep::DoubtProof,
            ],
        }
    }
}

/// The steps that none of this work can do without.
pub(crate) fn needed(group: StepGroup) -> impl Iterator<Item = CallStep> {
    let steps = group.steps().iter().copied();
    // Without its model, a review only goes without the guides, and says so.
    let steps = steps.filter(|step| *step != CallStep::CheckGuides);
    steps.filter(|step| matches!(switching(*step), Switching::Never(_)))
}

/// Every step that has a prompt of its own, in the order of the page.
pub(crate) fn all() -> impl Iterator<Item = CallStep> {
    let groups = StepGroup::ALL.into_iter();
    groups.flat_map(|group| group.steps().iter().copied())
}

pub(crate) fn name(step: CallStep) -> &'static str {
    match step {
        CallStep::Find => "Find",
        CallStep::CheckGuides => "Check the guides",
        CallStep::Verify => "Verify",
        CallStep::Sort => "Sort",
        CallStep::WeighFindings => "Weigh the findings",
        CallStep::DoubtMustFix => "Check Must fix again",
        CallStep::Summarize => "Summarize",
        CallStep::CheckTicket => "Check the ticket",
        CallStep::ExtractRules => "Read rules",
        CallStep::SearchRules => "Search the code",
        CallStep::JudgeRules => "Check rules",
        CallStep::DoubtBreaks => "Check broken rules again",
        CallStep::FindUnwritten => "Find unwritten rules",
        CallStep::CheckUnwritten => "Check unwritten rules",
        CallStep::WeighRules => "Check changed rules",
        CallStep::CheckComments => "Check comments",
        CallStep::DoubtComments => "Check comments again",
        CallStep::PlanProof => "Plan the proof",
        CallStep::RepairProof => "Fix the steps of a test",
        CallStep::DoubtProof => "Check the proof again",
        CallStep::Custom => "Custom prompt",
        CallStep::AnswerComment => "Answer comments",
        CallStep::DoubtAnswer => "Check the answer again",
        CallStep::LearnFromComments => "Learn from comments",
    }
}

pub(crate) fn does(step: CallStep) -> &'static str {
    match step {
        CallStep::Find => "Lists every possible bug",
        CallStep::CheckGuides => "Compares the change with the guides that are on",
        CallStep::Verify => "Tries to disprove each finding",
        CallStep::Sort => "Picks what deserves a comment",
        CallStep::WeighFindings => "Keeps what a maintainer would fix",
        CallStep::DoubtMustFix => "Checks what would stop a merge once more",
        CallStep::Summarize => "Says what changed and what to look at first",
        CallStep::CheckTicket => "Compares the change with the linked GitHub issue",
        CallStep::ExtractRules => "Turns your rule files into single rules",
        CallStep::SearchRules => "Finds the code that each rule is about",
        CallStep::JudgeRules => "Compares each rule with the code",
        CallStep::DoubtBreaks => "Looks again at code that seems to break a rule",
        CallStep::FindUnwritten => "Looks for rules that the code follows but nobody wrote down",
        CallStep::CheckUnwritten => "Tries to reject each of these rules",
        CallStep::WeighRules => "Checks that changed rules match the code",
        CallStep::CheckComments => "Checks that comments and texts match the code",
        CallStep::DoubtComments => "Tries to disprove each wrong comment",
        CallStep::PlanProof => "Decides what to try in the browser",
        CallStep::RepairProof => "Mends steps that did not work and tries again",
        CallStep::DoubtProof => "Looks at the pictures and doubts each result",
        CallStep::Custom => "Looks for what you ask",
        CallStep::AnswerComment => "Answers replies to findings",
        CallStep::DoubtAnswer => "Tries to disprove that a finding was wrong or is fixed",
        CallStep::LearnFromComments => {
            "Finds what people's own review comments say about the repository"
        }
    }
}

pub(crate) fn switching(step: CallStep) -> Switching {
    match step {
        CallStep::Find => Switching::Never("Always on. Without it there is nothing to report."),
        CallStep::CheckGuides => {
            Switching::Never("Runs only for guides that are on, under Agent setup > Guides.")
        }
        CallStep::Verify => {
            Switching::Never("Always on. Without it wrong findings would be reported.")
        }
        CallStep::Sort => Switching::Never("Always on. It decides which findings are reported."),
        CallStep::WeighFindings => {
            Switching::Allowed("Off. More findings are reported that nobody fixes.")
        }
        CallStep::DoubtMustFix => {
            Switching::Allowed("Off. More findings are called Must fix than have to be.")
        }
        CallStep::Summarize => Switching::Allowed("Off. The comment does not say what changed."),
        CallStep::CheckTicket => {
            Switching::Allowed("Off. The change is not compared with the linked issue.")
        }
        CallStep::WeighRules => {
            Switching::Allowed("Off. Changed rules are not compared with the code.")
        }
        CallStep::CheckComments => {
            Switching::Allowed("Off. Comments and texts are not compared with the code.")
        }
        CallStep::DoubtComments => Switching::Never("Goes on and off with Check comments."),
        CallStep::ExtractRules => Switching::Never("Always on. It is what finds your rules."),
        CallStep::SearchRules | CallStep::JudgeRules => {
            Switching::Never("Always on. Without it no rule can be checked.")
        }
        CallStep::DoubtBreaks => {
            Switching::Never("Always on. Without it good code would count as broken.")
        }
        CallStep::FindUnwritten | CallStep::CheckUnwritten => {
            Switching::Never("Runs only when you look for unwritten rules.")
        }
        CallStep::PlanProof => Switching::Never("Always on. Without it there is nothing to try."),
        CallStep::RepairProof => {
            Switching::Allowed("Off. A test that got stuck is not tried again.")
        }
        CallStep::DoubtProof => {
            Switching::Never("Always on. Without it a proof could be wrong unnoticed.")
        }
        CallStep::Custom => Switching::Never(""),
        CallStep::AnswerComment | CallStep::DoubtAnswer => {
            Switching::Never("Goes on and off with Answers in Settings.")
        }
        CallStep::LearnFromComments => {
            Switching::Never("Goes on and off under Memory in Settings.")
        }
    }
}

/// The text that the step comes with. Custom prompts have none.
pub(crate) fn default_prompt(step: CallStep) -> Option<&'static DefaultPrompt> {
    let prompts = knightsaber_engine::default_prompts().into_iter();
    let mut prompts = prompts.chain(knightsaber_proof::default_prompts());
    prompts.find(|prompt| prompt.step == step)
}

/// What the model gets to read besides its instructions, to follow "The model also gets".
pub(crate) fn input(step: CallStep) -> &'static str {
    match step {
        CallStep::Find => {
            "the title and description, the changed code, code it calls, your rules and knowledge \
             with how to use them, and which lines are new since the last review"
        }
        CallStep::CheckGuides => {
            "the title and description, the changed code, the rules of the guides that it can break, \
             and your own rules and knowledge, which count more"
        }
        CallStep::Verify => {
            "the findings, the code around them, and your rules and knowledge with how to use them"
        }
        CallStep::Sort => {
            "the checked findings, the rules they break, the changed files, and what earlier reviews \
             found with how to compare it"
        }
        CallStep::WeighFindings => {
            "all checked findings, the title and description, the changed code, and your knowledge with \
             how to use it"
        }
        CallStep::DoubtMustFix => {
            "the findings that would stop the merge, the title and description, the changed code, \
             code it calls, and your knowledge with how to use it"
        }
        CallStep::Summarize => "the title and description and the changed code",
        CallStep::CheckTicket => {
            "the title and text of the linked issues, the title and description, the changed lines"
        }
        CallStep::WeighRules => "the changed rules that seem wrong and their code",
        CallStep::CheckComments => "the changed comments and texts with their code",
        CallStep::DoubtComments => "the comments that seem wrong and their code",
        CallStep::ExtractRules => "your rule files",
        CallStep::SearchRules => "the rules and the names in the code",
        CallStep::JudgeRules => "the rules and the code that was found for them",
        CallStep::DoubtBreaks => "the rules that seem broken and their code",
        CallStep::FindUnwritten => "a part of the code without its comments, and the known rules",
        CallStep::CheckUnwritten => {
            "the rules that were found, places in the code, the known rules and your rule files"
        }
        CallStep::PlanProof => "your PROOF.md, the title and description, the changed code",
        CallStep::RepairProof => "the steps that got stuck and what the page showed",
        CallStep::DoubtProof => "what was claimed and what the browser showed",
        CallStep::AnswerComment => {
            "the finding, the replies below it, the code as it is now, and your rules and knowledge"
        }
        CallStep::DoubtAnswer => {
            "the finding, the claim about it and the code, but not the replies"
        }
        CallStep::LearnFromComments => {
            "the comments of a merged pull request with the names of their files, and what was \
             learned before"
        }
        CallStep::Custom => {
            "the title and description, the changed code in these files, the names of all others"
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn every_step_with_a_prompt_is_on_the_page_once() {
        let prompts = knightsaber_engine::default_prompts().into_iter();
        let prompts = prompts.chain(knightsaber_proof::default_prompts());
        let known: BTreeSet<_> = prompts.map(|prompt| prompt.step).collect();
        let shown: Vec<_> = all().collect();
        assert_eq!(shown.len(), known.len());
        assert_eq!(BTreeSet::from_iter(shown), known);
        assert!(all().all(|step| default_prompt(step).is_some()));
    }

    #[test]
    fn a_review_that_means_something_cannot_be_switched_off() {
        for step in [CallStep::Find, CallStep::Verify, CallStep::Sort] {
            assert!(matches!(switching(step), Switching::Never(_)));
        }
    }
}
