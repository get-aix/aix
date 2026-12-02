use super::local::{display_count, LocalUsageMetrics};
use crate::cli::UsageGroupBy;
use crate::run_history::RunStore;
use crate::usage_event::LocalUsageEvent;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

#[derive(Serialize)]
pub(super) struct GroupedUsage {
    by: UsageGroupBy,
    rows: Vec<Group>,
}

#[derive(Serialize)]
struct Group {
    key: Option<String>,
    metrics: LocalUsageMetrics,
}

pub(super) fn summarize(events: &[LocalUsageEvent], by: UsageGroupBy) -> GroupedUsage {
    let store = if by == UsageGroupBy::Project {
        RunStore::from_environment().ok()
    } else {
        None
    };
    let mut projects = HashMap::new();
    let mut groups = BTreeMap::<Option<String>, LocalUsageMetrics>::new();
    for event in events {
        let key = match by {
            UsageGroupBy::Model => event.model.as_deref(),
            UsageGroupBy::Tool => Some(event.logical_tool_name.as_str()),
            UsageGroupBy::Profile => Some(event.profile.as_str()),
            UsageGroupBy::Project => event.run_id.as_deref().and_then(|id| {
                projects
                    .entry((id, event.profile.as_str()))
                    .or_insert_with(|| {
                        let record = store.as_ref()?.get(id).ok()?;
                        if record.profile != event.profile || record.run_id.to_string() != id {
                            return None;
                        }
                        project_tag(&record.tags).map(str::to_owned)
                    })
                    .as_deref()
            }),
        };
        groups
            .entry(key.map(str::to_owned))
            .or_default()
            .add_event(event);
    }
    let rows = groups
        .into_iter()
        .map(|(key, metrics)| Group { key, metrics })
        .collect();
    GroupedUsage { by, rows }
}

fn project_tag(tags: &[String]) -> Option<&str> {
    let mut found = None;
    for name in tags.iter().filter_map(|tag| tag.strip_prefix("project:")) {
        // Treat project names as deliberate labels, never paths or terminal content.
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || found.is_some_and(|existing| existing != name)
        {
            return None;
        }
        found = Some(name);
    }
    found
}

impl GroupedUsage {
    pub(super) fn dimension(&self) -> &'static str {
        match self.by {
            UsageGroupBy::Model => "model",
            UsageGroupBy::Tool => "tool",
            UsageGroupBy::Profile => "profile",
            UsageGroupBy::Project => "project",
        }
    }

    pub(super) fn rows(&self) -> impl Iterator<Item = (Option<&str>, &LocalUsageMetrics)> {
        self.rows
            .iter()
            .map(|row| (row.key.as_deref(), &row.metrics))
    }

    pub(super) fn print_human(&self) {
        let dimension = self.dimension();
        println!("Grouped by {dimension}");
        if self.rows.is_empty() {
            println!("  (no events)");
        }
        for row in &self.rows {
            println!(
                "  {}  {} req  {} tok",
                row.key.as_deref().unwrap_or("(unattributed)"),
                row.metrics.request_count,
                display_count(row.metrics.total_tokens)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_unambiguous_deliberate_project_labels_are_used() {
        let clean = ["ignored", "project:one_2.0-rc", "project:one_2.0-rc"].map(str::to_owned);
        assert_eq!(project_tag(&clean), Some("one_2.0-rc"));
        let ambiguous = ["project:one", "project:two"].map(str::to_owned);
        assert_eq!(project_tag(&ambiguous), None);
        let path = ["project:/home/user/app"].map(str::to_owned);
        assert_eq!(project_tag(&path), None);
    }
}
