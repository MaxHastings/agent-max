//! Typed product choices are supplied by the planner, never parsed from prose.
use serde_json::{Value,json};
pub use protocol::planning::{Choice as DecisionFork,OptionItem as DecisionOption};

pub fn selected_text(option:&DecisionOption)->String{format!("{} — {}",option.label,option.detail)}
pub fn forks_to_json(forks:&[DecisionFork])->Value{json!(forks)}
pub fn format_decision_reply(answers:&[(String,String)])->String{
    let mut out=String::from("Decisions:\n");
    for(q,a)in answers{out.push_str(&format!("- {q} → {a}\n"));}
    out.push_str("\nContinue with the appropriate typed planning result based on these choices.");out
}
pub fn dig_deeper_prompt(question:&str)->String{
    format!("Dig deeper on this decision without changing files: {question}\nUse ask_choices with concrete tradeoffs and evidence.")
}
pub fn let_pi_decide_prompt(questions:&[String])->String{
    format!("The operator delegates these product choices: {}. Choose the most reversible appropriate options and return the appropriate typed planning result.",questions.join("; "))
}
#[test]
fn choices_are_serialized_without_parsing_prose(){
    let q=DecisionFork{question:"Storage?".into(),evidence:Some("Local app".into()),options:vec![DecisionOption{label:"Files".into(),detail:"Simple".into(),recommended:true}],rule:None};
    assert_eq!(forks_to_json(&[q])[0]["options"][0]["label"],"Files");
    assert!(format_decision_reply(&[("Storage?".into(),"Files".into())]).contains("Storage? → Files"));
}
