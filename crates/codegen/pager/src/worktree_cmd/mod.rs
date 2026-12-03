mod display;

use anyhow::{Result, bail};
use clap::Subcommand;
pub use grow_runtime::worktree::{DbStats, GcReport, RebuildReport, WorktreeRecord};

#[derive(Debug, clap::Args, Clone)]
pub struct WorktreeArgs {
    #[command(subcommand)]
    command: WorktreeCommand,
}

#[derive(Debug, Subcommand, Clone)]
enum WorktreeCommand {
    /// List tracked worktrees
    List {
        #[arg(long)]
        repo: Option<String>,
        #[arg(long, value_delimiter = ',')]
        r#type: Vec<String>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        all: bool,
    },
    /// Show details for a specific worktree
    Show { id_or_path: String },
    /// Remove worktrees
    Rm {
        #[arg(required = true)]
        ids: Vec<String>,
        #[arg(short, long)]
        force: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Garbage-collect orphaned/stale worktrees
    Gc {
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        max_age: Option<String>,
        #[arg(short, long)]
        force: bool,
    },
    /// Database maintenance
    Db {
        #[command(subcommand)]
        command: WorktreeDbCommand,
    },
}

#[derive(Debug, Subcommand, Clone)]
enum WorktreeDbCommand {
    /// Rebuild DB from filesystem scan
    Rebuild,
    /// Show DB statistics
    Stats,
    /// Print DB file path
    Path,
}

pub async fn run(args: WorktreeArgs) -> Result<()> {
    match args.command {
        WorktreeCommand::List {
            repo,
            r#type,
            json,
            all,
        } => {
            let records = grow_runtime::worktree::list_worktrees(repo.as_deref(), &r#type, all)?;
            if json {
                display::print_json(&records);
            } else {
                display::print_table(&records);
            }
            Ok(())
        }
        WorktreeCommand::Show { id_or_path } => {
            match grow_runtime::worktree::show_worktree(&id_or_path)? {
                Some(r) => {
                    display::print_show(&r);
                    Ok(())
                }
                None => bail!("worktree not found: {id_or_path}"),
            }
        }
        WorktreeCommand::Rm {
            ids,
            force,
            dry_run,
        } => {
            for id_or_path in &ids {
                match grow_runtime::worktree::remove_worktree_by_id_or_path(
                    id_or_path, force, dry_run,
                ) {
                    Ok(r) => {
                        if dry_run {
                            println!("  would remove: {}", r.resolved_path);
                        } else if r.removed {
                            println!("  removed: {}", r.resolved_path);
                        }
                    }
                    Err(e) => eprintln!("  error removing {id_or_path}: {e}"),
                }
            }
            Ok(())
        }
        WorktreeCommand::Gc {
            dry_run,
            max_age,
            force,
        } => {
            let max_age_secs = max_age
                .as_deref()
                .map(grow_runtime::worktree::parse_duration_secs)
                .transpose()?;
            let report = grow_runtime::worktree::gc_worktrees_mgmt(dry_run, max_age_secs, force)?;
            if dry_run {
                println!("Dry run \u{2014} no changes made.");
            }
            display::print_gc(&report);
            Ok(())
        }
        WorktreeCommand::Db { command } => match command {
            WorktreeDbCommand::Stats => {
                let stats = grow_runtime::worktree::worktree_db_stats()?;
                display::print_stats(&stats);
                Ok(())
            }
            WorktreeDbCommand::Path => {
                let path = grow_runtime::worktree::worktree_db_path()?;
                println!("{}", path.display());
                Ok(())
            }
            WorktreeDbCommand::Rebuild => {
                let report = grow_runtime::worktree::worktree_db_rebuild()?;
                display::print_rebuild(&report);
                Ok(())
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: WorktreeCommand,
    }

    #[test]
    fn rm_parses_short_and_long_force_flags() {
        let cli = Cli::parse_from(["test", "rm", "-f", "wt-1"]);
        assert!(matches!(
            cli.command,
            WorktreeCommand::Rm {
                force: true,
                dry_run: false,
                ..
            }
        ));
        let cli = Cli::parse_from(["test", "rm", "--force", "a", "b"]);
        if let WorktreeCommand::Rm { ids, force, .. } = cli.command {
            assert!(force);
            assert_eq!(ids, vec!["a", "b"]);
        } else {
            panic!("expected Rm variant");
        }
    }

    #[test]
    fn list_and_gc_flags_parse() {
        let cli = Cli::try_parse_from(["test", "list", "--json"]).unwrap();
        assert!(matches!(
            cli.command,
            WorktreeCommand::List {
                json: true,
                all: false,
                ..
            }
        ));
        let cli = Cli::parse_from(["test", "gc", "-f"]);
        assert!(matches!(
            cli.command,
            WorktreeCommand::Gc {
                force: true,
                dry_run: false,
                ..
            }
        ));
    }
}
