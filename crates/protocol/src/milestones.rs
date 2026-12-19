//! The canonical roadmap is one versioned, strict section of PROJECT_DIRECTION.md.
//! Free-form Direction prose and Verify remain outside it and are preserved.
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MilestoneStatus {
    Current,
    Upcoming,
    Done,
}
impl MilestoneStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Current => "CURRENT",
            Self::Upcoming => "UPCOMING",
            Self::Done => "DONE",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Milestone {
    pub number: u32,
    pub status: MilestoneStatus,
    pub title: String,
    pub exit_criteria: Option<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MilestonePlan {
    pub milestones: Vec<Milestone>,
}
impl MilestonePlan {
    pub fn active(&self) -> Option<&Milestone> {
        self.milestones
            .iter()
            .find(|m| m.status == MilestoneStatus::Current)
    }
    pub fn next(&self) -> Option<&Milestone> {
        let active = self.active()?;
        self.milestones.iter().find(|m| m.number > active.number)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Unstructured,
    Ready(MilestonePlan),
    Exhausted(MilestonePlan),
    Invalid,
}
impl State {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unstructured => "unstructured",
            Self::Ready(_) => "ready",
            Self::Exhausted(_) => "exhausted",
            Self::Invalid => "invalid",
        }
    }
    pub fn active(&self) -> Option<&Milestone> {
        if let Self::Ready(p) = self {
            p.active()
        } else {
            None
        }
    }
    pub fn plan(&self) -> Option<&MilestonePlan> {
        match self {
            Self::Ready(p) | Self::Exhausted(p) => Some(p),
            _ => None,
        }
    }
}

/// Structural Markdown headings outside fenced code, with exact byte offsets.
fn structural_lines(document: &str) -> Vec<(usize, &str)> {
    let mut fence: Option<(char, usize)> = None;
    let mut offset = 0;
    let mut out = Vec::new();
    for line in document.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let first = trimmed.chars().next();
        let count = first.map_or(0, |c| trimmed.chars().take_while(|x| *x == c).count());
        if let Some((marker, n)) = fence {
            if first == Some(marker)
                && count >= n
                && trimmed.chars().skip(count).all(char::is_whitespace)
            {
                fence = None;
            }
        } else if matches!(first, Some('`' | '~')) && count >= 3 {
            fence = Some((first.unwrap(), count));
        } else {
            out.push((offset, line));
        }
        offset += line.len();
    }
    out
}
/// Exactly one canonical heading, bounded before the next section.
pub fn named_section_bounds(
    document: &str,
    heading: &str,
) -> Result<Option<(usize, usize)>, &'static str> {
    let mut start = None;
    let mut end = document.len();
    for (offset, line) in structural_lines(document) {
        if line.trim_end() == heading {
            if start.is_some() {
                return Err("Duplicate canonical sections");
            }
            start = Some(offset);
        } else if start.is_some() && line.starts_with("## ") && end == document.len() {
            end = offset;
        }
    }
    Ok(start.map(|start| (start, end)))
}
pub fn section_bounds(document: &str) -> Result<Option<(usize, usize)>, &'static str> {
    named_section_bounds(document, "## Milestones")
}
fn heading(line: &str) -> Option<Milestone> {
    let rest = line.trim_end().strip_prefix("### Milestone ")?;
    let (number, rest) = rest.split_once(' ')?;
    let number = number.parse::<u32>().ok()?;
    if number == 0 {
        return None;
    }
    let (status, title) = rest.strip_prefix('(')?.split_once("): ")?;
    let status = match status {
        "CURRENT" => MilestoneStatus::Current,
        "UPCOMING" => MilestoneStatus::Upcoming,
        "DONE" => MilestoneStatus::Done,
        _ => return None,
    };
    let title = title.trim();
    if title.is_empty() {
        return None;
    }
    Some(Milestone {
        number,
        status,
        title: title.into(),
        exit_criteria: None,
    })
}
fn decode(section: &str) -> Option<MilestonePlan> {
    let mut plan = MilestonePlan::default();
    let mut version = false;
    for (_, line) in structural_lines(section) {
        if line.starts_with("<!-- agent-max roadmap:") {
            if version
                || line.trim_end() != "<!-- agent-max roadmap:v1 -->"
                || !plan.milestones.is_empty()
            {
                return None;
            }
            version = true;
        } else if line.starts_with("### ") {
            plan.milestones.push(heading(line)?);
        } else if let Some(criteria) = line.strip_prefix("Exit criteria:") {
            let item = plan.milestones.last_mut()?;
            if item.exit_criteria.is_some() || criteria.trim().is_empty() {
                return None;
            }
            item.exit_criteria = Some(criteria.trim().into());
        }
    }
    if plan.milestones.is_empty() {
        return None;
    }
    let mut previous = 0;
    let mut phase = 0;
    for item in &plan.milestones {
        let status = match item.status {
            MilestoneStatus::Done => 0,
            MilestoneStatus::Current => 1,
            MilestoneStatus::Upcoming => 2,
        };
        if item.number <= previous
            || status < phase
            || status == 1 && phase == 1
            || status != 0 && item.exit_criteria.is_none()
        {
            return None;
        }
        previous = item.number;
        phase = status;
    }
    if plan.active().is_none()
        && plan
            .milestones
            .iter()
            .any(|m| m.status != MilestoneStatus::Done)
    {
        return None;
    }
    Some(plan)
}
pub fn state(document: &str) -> State {
    let section = match section_bounds(document) {
        Ok(None) => return State::Unstructured,
        Ok(Some((a, b))) => &document[a..b],
        Err(_) => return State::Invalid,
    };
    let Some(plan) = decode(section) else {
        return State::Invalid;
    };
    if plan.active().is_some() {
        State::Ready(plan)
    } else {
        State::Exhausted(plan)
    }
}
/// Compatibility view of the same strict codec; invalid/imported prose never
/// yields an execution milestone.
pub fn parse(document: &str) -> MilestonePlan {
    state(document).plan().cloned().unwrap_or_default()
}
pub fn read_from(root: &Path) -> Option<MilestonePlan> {
    let document = crate::direction::read(root)?;
    state(&document.text).plan().cloned()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoadmapDraft {
    #[serde(default)]
    pub context: String,
    pub milestones: Vec<RoadmapItem>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoadmapItem {
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub exit_criteria: String,
}
fn line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
impl RoadmapDraft {
    pub fn render(&self) -> Option<String> {
        if self.milestones.is_empty() {
            return None;
        }
        let mut out = "## Milestones\n<!-- agent-max roadmap:v1 -->\n".to_owned();
        let context = line(&self.context);
        if !context.is_empty() {
            out.push_str(&format!("\nAgreed project decisions: {context}\n"));
        }
        for (index, item) in self.milestones.iter().enumerate() {
            let title = line(&item.title);
            let criteria = line(&item.exit_criteria);
            let detail = line(&item.detail);
            if title.is_empty() || criteria.is_empty() {
                return None;
            }
            out.push_str(&format!(
                "\n### Milestone {} ({}): {}\n",
                index + 1,
                if index == 0 { "CURRENT" } else { "UPCOMING" },
                title
            ));
            if !detail.is_empty() {
                out.push_str(&format!("Detail: {detail}\n"));
            }
            out.push_str(&format!("Exit criteria: {criteria}\n"));
        }
        initial_section(&out).then_some(out)
    }
}
/// Replace only the unfinished plan, preserving completed milestone blocks
/// byte-for-byte. The prior full document remains in the accepted Direction
/// decision. Empty draft explicitly retires all unfinished milestones.
pub fn replace_remaining(document:&str,draft:&RoadmapDraft)->Option<String>{
    let bounds=section_bounds(document).ok()?;
    let prior_state=state(document);
    if prior_state==State::Invalid{return None;}
    let mut done_blocks=String::new();let mut last=0;
    if let Some((a,b))=bounds{
        let section=&document[a..b];
        let positions:Vec<_>=structural_lines(section).into_iter().filter_map(|(offset,line)|heading(line).map(|item|(offset,item))).collect();
        for (index,(offset,item)) in positions.iter().enumerate(){
            if item.status!=MilestoneStatus::Done{break;}
            let end=positions.get(index+1).map_or(section.len(),|(offset,_)|*offset);
            done_blocks.push_str(&section[*offset..end]);last=item.number;
        }
    }
    let mut replacement=String::new();
    if !done_blocks.is_empty()||!draft.milestones.is_empty(){
        replacement.push_str("## Milestones\n<!-- agent-max roadmap:v1 -->\n");
        let context=line(&draft.context);
        if !context.is_empty(){replacement.push_str(&format!("\nAgreed project decisions: {context}\n"));}
        if !done_blocks.is_empty(){replacement.push('\n');replacement.push_str(&done_blocks);}
        for (index,item) in draft.milestones.iter().enumerate(){
            let title=line(&item.title);let criteria=line(&item.exit_criteria);let detail=line(&item.detail);
            if title.is_empty()||criteria.is_empty(){return None;}
            let number=last.checked_add(u32::try_from(index+1).ok()?)?;
            if !replacement.ends_with('\n'){replacement.push('\n');}
            replacement.push_str(&format!("\n### Milestone {number} ({}): {title}\n",if index==0{"CURRENT"}else{"UPCOMING"}));
            if !detail.is_empty(){replacement.push_str(&format!("Detail: {detail}\n"));}
            replacement.push_str(&format!("Exit criteria: {criteria}\n"));
        }
        if !replacement.ends_with('\n'){replacement.push('\n');}
    }
    let out=if let Some((a,b))=bounds{format!("{}{replacement}{}",&document[..a],&document[b..])}
    else if replacement.is_empty(){document.to_owned()}
    else{
        // Insert before an existing Verify section, including one at EOF,
        // rather than changing any byte of its authoritative command block.
        let insert=named_section_bounds(document,"## Verify Command").ok()?.map_or(document.len(),|(a,_)|a);
        let (before,after)=document.split_at(insert);
        let gap=if before.is_empty()||before.ends_with('\n'){""}else{"\n"};
        format!("{before}{gap}{replacement}{after}")
    };
    let state=state(&out);
    (!matches!(state,State::Invalid)).then_some(out)
}
pub fn initial_section(section: &str) -> bool {
    if section_bounds(section) != Ok(Some((0, section.len()))) {
        return false;
    }
    let State::Ready(plan) = state(section) else {
        return false;
    };
    plan.milestones.iter().enumerate().all(|(i, m)| {
        m.number as usize == i + 1
            && m.status
                == if i == 0 {
                    MilestoneStatus::Current
                } else {
                    MilestoneStatus::Upcoming
                }
            && m.exit_criteria.as_ref().is_some_and(|x| !x.is_empty())
    })
}
/// Historical migration: exact section only, not arbitrary task titles/prose.
pub fn legacy_section(document: &str) -> Option<String> {
    let (a, b) = section_bounds(document).ok()??;
    let section = &document[a..b];
    initial_section(section).then(|| section.to_owned())
}
pub fn initialize(document: &str, section: &str) -> Option<String> {
    if state(document) != State::Unstructured || !initial_section(section) {
        return None;
    }
    let mut out = document.to_owned();
    if !out.is_empty() {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push('\n');
    }
    if structural_lines(section)
        .iter()
        .any(|(_, line)| line.trim_end() == "<!-- agent-max roadmap:v1 -->")
    {
        out.push_str(section);
    } else {
        let (_, body) = section.split_once('\n')?;
        out.push_str("## Milestones\n<!-- agent-max roadmap:v1 -->\n");
        out.push_str(body);
    }
    if crate::task_scope::verify_command(&out) != crate::task_scope::verify_command(document) {
        return None;
    }
    matches!(state(&out), State::Ready(_)).then_some(out)
}
/// Append an agreed milestone through the same codec; existing bytes outside
/// the canonical section are never rewritten.
pub fn append(document: &str, title: &str, criteria: &str) -> Option<String> {
    let title = line(title);
    let criteria = line(criteria);
    if title.is_empty() || criteria.is_empty() {
        return None;
    }
    let plan = match state(document) {
        State::Invalid => return None,
        State::Unstructured => {
            let section = RoadmapDraft {
                context: String::new(),
                milestones: vec![RoadmapItem {
                    title,
                    detail: String::new(),
                    exit_criteria: criteria,
                }],
            }
            .render()?;
            return initialize(document, &section);
        }
        State::Ready(plan) | State::Exhausted(plan) => plan,
    };
    if plan
        .milestones
        .iter()
        .any(|m| m.title == title || m.exit_criteria.as_deref() == Some(criteria.as_str()))
    {
        return None;
    }
    let number = plan.milestones.last()?.number.checked_add(1)?;
    let status = if plan.active().is_some() {
        "UPCOMING"
    } else {
        "CURRENT"
    };
    let (_, end) = section_bounds(document).ok()??;
    let mut out = document[..end].to_owned();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(
        "\n### Milestone {number} ({status}): {title}\nExit criteria: {criteria}\n\n"
    ));
    out.push_str(&document[end..]);
    if crate::task_scope::verify_command(&out) != crate::task_scope::verify_command(document) {
        return None;
    }
    matches!(state(&out), State::Ready(_)).then_some(out)
}
/// Only the actual canonical heading bytes change; free-form prose and Verify
/// remain exactly intact. Runtime assigns transition status, not an LLM.
pub fn advance(document: &str) -> Option<String> {
    let State::Ready(plan) = state(document) else {
        return None;
    };
    let current = plan.active()?;
    let next = plan.next();
    let (a, b) = section_bounds(document).ok()??;
    let mut result = document.to_owned();
    let lines = structural_lines(&document[a..b]);
    for (offset, line) in lines.into_iter().rev() {
        if let Some(item) = heading(line) {
            let replacement = if item.number == current.number {
                Some(("CURRENT", "DONE"))
            } else if next.is_some_and(|m| m.number == item.number) {
                Some(("UPCOMING", "CURRENT"))
            } else {
                None
            };
            if let Some((from, to)) = replacement {
                result.replace_range(
                    a + offset..a + offset + line.len(),
                    &line.replacen(&format!("({from})"), &format!("({to})"), 1),
                );
            }
        }
    }
    if crate::task_scope::verify_command(&result) != crate::task_scope::verify_command(document) {
        return None;
    }
    matches!(state(&result), State::Ready(_) | State::Exhausted(_)).then_some(result)
}
pub fn persist_advance(root: &Path, expected: &str) -> std::io::Result<()> {
    let snapshot = crate::direction::snapshot(root)?;
    if snapshot.authoritative.as_deref() != Some(expected) {
        return Err(std::io::Error::other("Roadmap changed. Review again."));
    }
    let next =
        advance(expected).ok_or_else(|| std::io::Error::other("Check the milestone order"))?;
    crate::direction::write_snapshot(root, &snapshot, &next)
}

#[cfg(test)]
mod tests {
    use super::*;
    const LEGACY: &str = "# Local-first notes\n\n## Scope\nKeep entries locally.\n\n## Milestone 1 — Core\nCreate and view entries.\n\n## Verify Command\n`cargo test`\n";
    const PLAN: &str = "## Milestones\n<!-- agent-max roadmap:v1 -->\n### Milestone 1 (CURRENT): Core\nExit criteria: tests pass\n### Milestone 2 (UPCOMING): Polish\nExit criteria: usable\n";
    #[test]
    fn imported_prose_is_not_a_runtime_plan_and_initialization_preserves_bytes() {
        assert_eq!(state(LEGACY), State::Unstructured);
        let doc = initialize(LEGACY, PLAN).unwrap();
        assert!(doc.starts_with(LEGACY));
        assert_eq!(
            crate::task_scope::verify_command(&doc).as_deref(),
            Some("cargo test")
        );
        assert_eq!(state(&doc).active().unwrap().number, 1);
        assert!(initialize(&doc, PLAN).is_none());
    }
    #[test]
    fn malformed_or_duplicate_canonical_plan_never_grants_execution() {
        for doc in [
            PLAN.replace("Exit criteria: usable", ""),
            PLAN.replace("CURRENT", "UPCOMING"),
            PLAN.replace("CURRENT", "DONE"),
            PLAN.replace("UPCOMING", "CURRENT"),
            PLAN.replace("2 (UPCOMING)", "1 (UPCOMING)"),
            PLAN.replace("UPCOMING", "BOGUS"),
            format!("{PLAN}\n{PLAN}"),
            PLAN.replace("roadmap:v1", "roadmap:v99"),
        ] {
            assert_eq!(state(&doc), State::Invalid);
            assert!(advance(&doc).is_none());
            assert!(initialize(&doc, PLAN).is_none());
        }
    }
    #[test]
    fn fenced_example_does_not_define_a_plan_or_get_advanced() {
        let prose = format!("# Example\n```md\n{PLAN}```\n## Verify Command\ntrue\n");
        assert_eq!(state(&prose), State::Unstructured);
        let doc = initialize(&prose, PLAN).unwrap();
        let next = advance(&doc).unwrap();
        assert!(next.starts_with(&prose));
        assert_eq!(state(&next).active().unwrap().number, 2);
        assert!(matches!(
            state(&advance(&next).unwrap()),
            State::Exhausted(_)
        ));
    }
    #[test]
    fn typed_draft_assigns_status_and_rejects_invalid_items() {
        let draft = RoadmapDraft {
            context: "GUI selected".into(),
            milestones: vec![
                RoadmapItem {
                    title: "Core".into(),
                    detail: "Implement GUI".into(),
                    exit_criteria: "works".into(),
                },
                RoadmapItem {
                    title: "Polish".into(),
                    detail: String::new(),
                    exit_criteria: "usable".into(),
                },
            ],
        };
        let doc = draft.render().unwrap();
        assert!(doc.contains("GUI selected"));
        assert_eq!(state(&doc).active().unwrap().number, 1);
        assert!(
            RoadmapDraft {
                context: String::new(),
                milestones: vec![]
            }
            .render()
            .is_none()
        );
    }
    #[test]
    fn historical_section_migration_ignores_title_and_preserves_only_valid_exact_plan() {
        let proposed =
            format!("A roadmap fragment, not an executable task.\n\n{PLAN}\n## Other\nUntrusted");
        assert_eq!(
            legacy_section(&proposed).as_deref(),
            Some(format!("{PLAN}\n").as_str())
        );
        assert!(legacy_section(&format!("{proposed}\n{PLAN}")).is_none());
        assert!(legacy_section("Milestone 1: prose").is_none());
    }
    #[test]
    fn strict_transition_rejects_stale_card() {
        let root = std::env::temp_dir().join(format!(
            "advance-{}-{}",
            std::process::id(),
            crate::evidence::timestamp()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let doc = initialize(LEGACY, PLAN).unwrap();
        std::fs::write(root.join("PROJECT_DIRECTION.md"), &doc).unwrap();
        persist_advance(&root, &doc).unwrap();
        assert!(persist_advance(&root, &doc).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }
}
