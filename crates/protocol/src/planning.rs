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
/// A one-off executable test plan. Generated files and execution start in
/// a host-created private scratch directory; project inputs stay in a separate
/// immutable source snapshot. No shell serialization or saved Verify codec.
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemporaryCheckPlan{
    pub purpose:String,
    #[serde(default)] pub files:Vec<TemporaryCheckFile>,
    pub steps:Vec<TemporaryCheckStep>,
}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemporaryCheckFile{pub path:String,pub content:String}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemporaryCheckStep{pub program:String,#[serde(default)] pub args:Vec<TemporaryCheckArg>}
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(untagged,deny_unknown_fields)]
pub enum TemporaryCheckArg{Literal(String),Source{source:String}}
/// Exact portable relative names only; a source root may be requested as ".".
pub fn temporary_relative(path:&str)->bool{
    !path.is_empty()&&path.len()<=1024&&!path.contains(['\\','\0'])
        &&!path.chars().any(char::is_control)
        &&path.split('/').all(|part|!part.is_empty()&&part!="."&&part!="..")
        &&std::path::Path::new(path).components().all(|c|matches!(c,std::path::Component::Normal(_)))
}
impl TemporaryCheckPlan{
    /// Purpose text is not execution; changing only the label or file list
    /// order cannot manufacture a separate corrected attempt.
    pub fn same_execution(&self,other:&Self)->bool{
        self.steps==other.steps&&self.files.len()==other.files.len()
            &&self.files.iter().all(|file|other.files.contains(file))
    }
    pub fn valid(&self)->bool{
        if self.purpose.trim().is_empty()||self.purpose.len()>4096||self.files.len()>32||self.steps.is_empty()||self.steps.len()>16{return false;}
        let mut files=std::collections::BTreeSet::new();
        if self.files.iter().any(|f|!temporary_relative(&f.path)||!files.insert(&f.path))||self.files.iter().map(|f|f.content.len()).sum::<usize>()>256*1024{return false;}
        if files.iter().any(|a|files.iter().any(|b|a!=b&&std::path::Path::new(b).starts_with(std::path::Path::new(a)))){return false;}
        let mut arg_bytes=0usize;
        for step in &self.steps{
            let program=&step.program;
            let valid_program=if let Some(path)=program.strip_prefix("./"){temporary_relative(path)}else{temporary_relative(program)&&!program.contains('/')&&!program.starts_with('-')};
            if !valid_program||program.len()>256||step.args.len()>128{return false;}
            for arg in &step.args{
                match arg{
                    TemporaryCheckArg::Literal(value)=>{if value.contains('\0'){return false;}arg_bytes=arg_bytes.saturating_add(value.len());},
                    TemporaryCheckArg::Source{source}=>{if source!="."&&!temporary_relative(source){return false;}arg_bytes=arg_bytes.saturating_add(source.len());},
                }
            }
        }
        arg_bytes<=128*1024
    }
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Result {
    Work { title: String, description: String },
    Roadmap { draft: RoadmapDraft },
    Choice { questions: Vec<Choice> },
    Advance { evidence: String },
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
                mode == Mode::Work && nonempty(title) && nonempty(description)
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
    fn temporary_plan_is_typed_bounded_and_has_no_escaping_paths(){
        let make=|files:serde_json::Value,program:&str,args:serde_json::Value|serde_json::from_value::<TemporaryCheckPlan>(serde_json::json!({"purpose":"test","files":files,"steps":[{"program":program,"args":args}]})).unwrap();
        assert!(make(serde_json::json!([{"path":"check/test.py","content":"print(1)"}]),"python3",serde_json::json!(["check/test.py",{"source":"src/lib.rs"}])).valid());
        assert!(make(serde_json::json!([]),"./result",serde_json::json!([{"source":"."}])).valid());
        for path in ["../escape","/absolute","a/../b","a//b","a/./b"]{assert!(!make(serde_json::json!([{"path":path,"content":"x"}]),"python3",serde_json::json!([])).valid());}
        for program in ["../escape","/tmp/x","a/b","-p","./../x"]{assert!(!make(serde_json::json!([]),program,serde_json::json!([])).valid());}
        assert!(!make(serde_json::json!([{"path":"a","content":"x"},{"path":"a","content":"y"}]),"python3",serde_json::json!([])).valid());
        assert!(!make(serde_json::json!([{"path":"a","content":"x"},{"path":"a/b","content":"y"}]),"python3",serde_json::json!([])).valid());
        assert!(!make(serde_json::json!([]),"python3",serde_json::json!([{"source":"../escape"}])).valid());
        assert!(!make(serde_json::json!([{"path":"x","content":"x".repeat(256*1024+1)}]),"python3",serde_json::json!([])).valid());
    }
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
        assert!(work.allowed(Mode::Work));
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
