use anyhow::Result;
use clap::Subcommand;
use grow_runtime::storage::{
    SessionListEntry, StorageError, delete_session_in, list_sessions_in, search_sessions_in,
};
use grow_runtime::worktree::lookup_worktree_label;

#[derive(Debug, clap::Args, Clone)]
pub struct SessionsArgs {
    #[command(subcommand)]
    command: SessionsCommand,
}

#[derive(Debug, Subcommand, Clone)]
enum SessionsCommand {
    /// List recent sessions
    List {
        /// Maximum number of sessions to show
        #[arg(short = 'n', long, default_value = "20")]
        limit: usize,
    },
    /// Search sessions by keyword
    Search {
        /// Search query (searches titles, prompts, and journal content).
        query: String,
        /// Maximum number of sessions to show
        #[arg(short = 'n', long, default_value = "20")]
        limit: usize,
    },
    /// Permanently delete a session from history
    Delete {
        /// Session id to delete.
        id: String,
    },
}

pub async fn run(args: SessionsArgs) -> Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| ".".into());
    let home = config::grow_home();

    match args.command {
        SessionsCommand::List { limit } => {
            let mut sessions = list_sessions_in(&home, Some(&cwd))?;
            sessions.truncate(limit);
            print_sessions_grouped(&sessions);
        }
        SessionsCommand::Search { query, limit } => {
            let mut hits = search_sessions_in(&home, &query)?;
            hits.truncate(limit);
            for hit in &hits {
                let title = hit
                    .meta
                    .resolved_title()
                    .and_then(crate::views::session_title::clean_single_line_session_title)
                    .unwrap_or_else(|| "(untitled)".to_owned());
                let time = chrono::DateTime::from_timestamp_millis(hit.meta.updated_at_ms)
                    .map(|dt| {
                        dt.with_timezone(&chrono::Local)
                            .format("%b %d, %l:%M%P")
                            .to_string()
                    })
                    .unwrap_or_default();
                let snippet = crate::views::session_title::session_search_snippet(&hit.meta)
                    .unwrap_or_default();
                println!("{}\t{}\n  {}\n  {}", hit.meta.id, time, title, snippet);
            }
            println!("\nTotal: {}", hits.len());
        }
        SessionsCommand::Delete { id } => match delete_session_in(&home, &id) {
            Ok(()) => println!("Deleted session {id}"),
            Err(StorageError::NotFound(_)) => println!("No session found with id {id}."),
            Err(err) => return Err(err.into()),
        },
    }

    Ok(())
}

fn format_date_short(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "-".to_owned())
}

fn print_sessions_grouped(sessions: &[SessionListEntry]) {
    if sessions.is_empty() {
        println!("No sessions found.");
        return;
    }

    let labeled: Vec<(Option<String>, &SessionListEntry)> = sessions
        .iter()
        .map(|s| {
            let lbl = s
                .meta
                .worktree_branch
                .clone()
                .or_else(|| lookup_worktree_label(&s.meta.cwd));
            (lbl, s)
        })
        .collect();

    let mut groups: std::collections::BTreeMap<Option<&str>, Vec<&SessionListEntry>> =
        std::collections::BTreeMap::new();
    for (lbl, s) in &labeled {
        groups.entry(lbl.as_deref()).or_default().push(*s);
    }

    let header = format!(
        "{:<36}  {:<10}  {:<10}  {}",
        "SESSION ID", "CREATED", "UPDATED", "SUMMARY"
    );

    let none_group = groups.remove(&None);
    let print_group = |label_line: &str, members: &[&SessionListEntry]| {
        println!("\n{label_line}");
        println!("{header}");
        for s in members {
            let summary = s
                .meta
                .resolved_title()
                .and_then(crate::views::session_title::clean_single_line_session_title)
                .unwrap_or_else(|| "(untitled)".to_owned());
            let truncated: String = summary.chars().take(50).collect();
            let created = format_date_short(s.meta.created_at_ms);
            let updated = format_date_short(s.meta.updated_at_ms);
            println!(
                "{:<36}  {:<10}  {:<10}  {}",
                s.meta.id, created, updated, truncated
            );
        }
    };

    for (label, members) in &groups {
        let line = format!("Label: {}", label.unwrap_or(""));
        print_group(&line, members);
    }
    if let Some(members) = &none_group {
        print_group("(no label)", members);
    }
}
