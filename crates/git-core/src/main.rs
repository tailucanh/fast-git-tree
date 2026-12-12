use clap::{Parser, Subcommand};
use git_core::GitEngine;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "fast-git-core", about = "High-speed Rust Git engine CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Print full repo snapshot (status, branches, tags, stashes, commit graph) as JSON
    Snapshot {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 200)]
        limit: usize,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Print working tree status as JSON
    Status {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
    },
    /// Print commit log with computed graph lanes as JSON
    Log {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Print parsed diff for a working tree file or commit OID as JSON
    Diff {
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        #[arg(long)]
        commit: Option<String>,
        #[arg(long)]
        file: Option<String>,
        #[arg(long, default_value_t = false)]
        staged: bool,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Commands::Snapshot {
            repo,
            limit,
            branch,
        } => {
            let snap = GitEngine::load_snapshot(&repo, limit, branch.as_deref())?;
            println!("{}", serde_json::to_string_pretty(&snap)?);
            Ok(())
        }
        Commands::Status { repo } => {
            let r = GitEngine::open_repo(&repo)?;
            let st = GitEngine::read_status(&r)?;
            println!("{}", serde_json::to_string_pretty(&st)?);
            Ok(())
        }
        Commands::Log {
            repo,
            limit,
            branch,
        } => {
            let r = GitEngine::open_repo(&repo)?;
            let (_, _, ref_map) = GitEngine::read_refs(&r)?;
            let (commits, has_more) =
                GitEngine::read_commits(&r, &ref_map, limit, branch.as_deref())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "commits": commits,
                    "has_more": has_more,
                }))?
            );
            Ok(())
        }
        Commands::Diff {
            repo,
            commit,
            file,
            staged,
        } => {
            let files = if let Some(oid) = commit {
                GitEngine::diff_commit(&repo, &oid)?
            } else if let Some(file_path) = file {
                GitEngine::diff_working_file(&repo, &file_path, staged)?
            } else {
                anyhow::bail!("supply either --commit <oid> or --file <path>");
            };
            println!("{}", serde_json::to_string_pretty(&files)?);
            Ok(())
        }
    }
}
