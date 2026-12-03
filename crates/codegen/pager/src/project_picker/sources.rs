//! Data sources for the project picker: recent directories from session history.

use std::path::{Path, PathBuf};

use chrono::{DateTime, TimeZone, Utc};

pub async fn collect_recent_dirs(limit: usize) -> Vec<(PathBuf, DateTime<Utc>)> {
    match tokio::task::spawn_blocking(move || {
        let entries = match grow_runtime::storage::list_sessions_in(&config::grow_home(), None) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(error = %e, "project picker: failed to list recent sessions");
                return vec![];
            }
        };
        let mut latest: std::collections::HashMap<String, DateTime<Utc>> = Default::default();
        for s in entries.into_iter().take(500) {
            let ts = Utc
                .timestamp_millis_opt(s.meta.updated_at_ms)
                .single()
                .unwrap_or_else(Utc::now);
            let entry = latest.entry(s.meta.cwd).or_insert(ts);
            if ts > *entry {
                *entry = ts;
            }
        }
        let mut projects: Vec<(PathBuf, DateTime<Utc>)> = latest
            .into_iter()
            .filter_map(|(cwd, ts)| {
                let p = PathBuf::from(&cwd);
                if p.is_dir() && super::detection::is_project_dir(&p) {
                    Some((p, ts))
                } else {
                    None
                }
            })
            .collect();
        projects.sort_by(|a, b| b.1.cmp(&a.1));
        projects.truncate(limit);
        projects
    })
    .await
    {
        Ok(projects) => projects,
        Err(error) => {
            tracing::warn!(error = %error, "project picker: recent directory aggregation failed");
            vec![]
        }
    }
}

pub fn display_path(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}
