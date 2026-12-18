//! Typed discovery outputs. Display text is never an action tag.
use crate::milestones::RoadmapDraft;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Work,
    Roadmap,
    DecisionOnly,
    Verification,
    Outcome,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OptionItem {
    pub label: String,
    pub detail: String,
    #[serde(default)]
    pub recommended: bool,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub question: String,
    #[serde(default)]
    pub evidence: Option<String>,
    pub options: Vec<OptionItem>,
    #[serde(default)]
    pub rule: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Result {
    Work { title: String, description: String },
    Roadmap { draft: RoadmapDraft },
    Choice { questions: Vec<Choice> },
    Advance { evidence: String },
    OutcomeReady { evidence: String },
    Verification { command:String, purpose:String, #[serde(default)] scratch_outputs:Vec<crate::task_scope::ScratchOutput>, #[serde(default)] requires_trusted:bool },
    NoWork { summary: String },
}
impl Result {
    pub fn proposal_text(&self) -> Option<(String, String)> {
        match self {
            Self::Work { title, description } => Some((title.clone(), description.clone())),
            Self::Roadmap { draft } => Some(("Project roadmap".into(), draft.render()?)),
            _ => None,
        }
    }
    pub fn allowed(&self, mode: Mode) -> bool {
        let nonempty = |s: &str| !s.trim().is_empty();
        match self {
            Self::Work { title, description } => {
                matches!(mode,Mode::Work|Mode::Outcome) && nonempty(title) && nonempty(description)
            }
            Self::Roadmap { draft } => mode == Mode::Roadmap && draft.render().is_some(),
            Self::Choice { questions } => {
                !questions.is_empty()
                    && questions
                        .iter()
                        .enumerate()
                        .all(|(i, q)| !questions[..i].iter().any(|p| p.question == q.question))
                    && questions.iter().all(|q| {
                        nonempty(&q.question)
                            && q.options.len() >= 2
                            && q.options
                                .iter()
                                .all(|o| nonempty(&o.label) && nonempty(&o.detail))
                            && q.options
                                .iter()
                                .enumerate()
                                .all(|(i, o)| !q.options[..i].iter().any(|p| p.label == o.label))
                    })
            }
            Self::OutcomeReady { evidence } => mode == Mode::Outcome && nonempty(evidence),
            Self::Advance { evidence } => mode == Mode::Work && nonempty(evidence),
            Self::Verification{command,purpose,scratch_outputs,requires_trusted}=>mode==Mode::Verification&&crate::task_scope::valid_planned_check(command)&&nonempty(purpose)&&crate::task_scope::valid_check_outputs(scratch_outputs)&&(!requires_trusted||scratch_outputs.is_empty()),
            Self::NoWork { summary } => nonempty(summary),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_kind_is_enforced_by_invocation_not_display_text() {
        let work = Result::Work {
            title: "Approve project direction".into(),
            description: "## Milestones\nThis is still a work result.".into(),
        };
        let draft = Result::Roadmap {
            draft: RoadmapDraft {
                context: "GUI chosen".into(),
                milestones: vec![crate::milestones::RoadmapItem {
                    title: "Core".into(),
                    detail: String::new(),
                    exit_criteria: "Tests pass".into(),
                }],
            },
        };
        assert!(work.allowed(Mode::Work) && work.allowed(Mode::Outcome));
        let ready=Result::OutcomeReady{evidence:"Observed actual implementation".into()};
        assert!(ready.allowed(Mode::Outcome)&&!ready.allowed(Mode::Work)&&!ready.allowed(Mode::Roadmap));
        assert!(!Result::Advance{evidence:"ready".into()}.allowed(Mode::Outcome));
        assert!(!work.allowed(Mode::Roadmap) && !work.allowed(Mode::DecisionOnly));
        assert!(
            draft.allowed(Mode::Roadmap)
                && !draft.allowed(Mode::Work)
                && !draft.allowed(Mode::DecisionOnly)
        );
        assert!(
            !Result::Advance {
                evidence: "looks done".into()
            }
            .allowed(Mode::DecisionOnly)
        );
        assert!(
            Result::NoWork {
                summary: "No changes justified".into()
            }
            .allowed(Mode::DecisionOnly)
        );
    }
}
