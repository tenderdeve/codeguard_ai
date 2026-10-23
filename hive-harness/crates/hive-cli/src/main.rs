//! `hive`: validate, dry-run and run multi-agent playbooks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use hive_core::{DryRunOptions, Playbook, RunOptions, StopReason, Validation};
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "hive", version, about = "Run multi-agent playbooks over ACP")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a playbook: schema, seats, phase references and template variables.
    Validate { playbook: PathBuf },
    /// Print the resolved seats and every prompt, without starting any agent.
    DryRun {
        playbook: PathBuf,
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Replaces the playbook's brief.
        #[arg(long)]
        brief: Option<String>,
        /// Extra template variable, KEY=VALUE (repeatable).
        #[arg(long = "var", value_parser = parse_var)]
        vars: Vec<(String, String)>,
    },
    /// Run a playbook against a workspace.
    Run {
        playbook: PathBuf,
        /// Directory every seat works in.
        #[arg(long)]
        workspace: PathBuf,
        /// Replaces the playbook's brief.
        #[arg(long)]
        brief: Option<String>,
        /// Extra template variable, KEY=VALUE (repeatable).
        #[arg(long = "var", value_parser = parse_var)]
        vars: Vec<(String, String)>,
        /// Runs go to <out>/<UTC stamp>-<playbook name>.
        #[arg(long, default_value = "runs")]
        out: PathBuf,
        /// Use exactly this run directory instead.
        #[arg(long)]
        run_dir: Option<PathBuf>,
        /// Do not echo events to stderr.
        #[arg(long)]
        quiet: bool,
    },
}

fn parse_var(text: &str) -> Result<(String, String), String> {
    let (k, v) = text
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got {text:?}"))?;
    Ok((k.trim().to_string(), v.to_string()))
}

fn load(path: &Path) -> Result<(Playbook, Validation), ExitCode> {
    let playbook = Playbook::load(path).map_err(|e| {
        eprintln!("error: {e}");
        ExitCode::from(2)
    })?;
    let report = hive_core::validate(&playbook);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    for error in &report.errors {
        eprintln!("error: {error}");
    }
    if report.is_ok() {
        Ok((playbook, report))
    } else {
        eprintln!("{}: {} error(s)", path.display(), report.errors.len());
        Err(ExitCode::from(2))
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Validate { playbook } => match load(&playbook) {
            Ok((pb, _)) => {
                println!(
                    "ok: {} ({} seats, {} phases)",
                    pb.name,
                    pb.seats.len(),
                    pb.phases.len()
                );
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Command::DryRun {
            playbook,
            workspace,
            brief,
            vars,
        } => match load(&playbook) {
            Ok((pb, _)) => {
                let vars: BTreeMap<String, String> = vars.into_iter().collect();
                print!(
                    "{}",
                    hive_core::dry_run(
                        &pb,
                        &DryRunOptions {
                            workspace: workspace.as_deref(),
                            brief: brief.as_deref(),
                            vars: &vars,
                        }
                    )
                );
                ExitCode::SUCCESS
            }
            Err(code) => code,
        },
        Command::Run {
            playbook,
            workspace,
            brief,
            vars,
            out,
            run_dir,
            quiet,
        } => {
            let (pb, _) = match load(&playbook) {
                Ok(loaded) => loaded,
                Err(code) => return code,
            };
            let workspace = match workspace.canonicalize() {
                Ok(dir) if dir.is_dir() => dir,
                _ => {
                    eprintln!(
                        "error: workspace {} is not a directory",
                        workspace.display()
                    );
                    return ExitCode::from(2);
                }
            };
            let run_dir = run_dir.unwrap_or_else(|| hive_core::run_dir(&out, &pb));
            let options = RunOptions {
                workspace,
                run_dir,
                brief,
                vars: vars.into_iter().collect(),
                echo: !quiet,
                force: CancellationToken::new(),
            };
            run(&pb, options).await
        }
    }
}

/// The first SIGINT, SIGTERM, SIGHUP or SIGQUIT stops the run cleanly; a
/// second one kills the seats without waiting.
fn watch_signals(stop: CancellationToken, force: CancellationToken) {
    use tokio::signal::unix::{SignalKind, signal};
    let kinds = [
        SignalKind::interrupt(),
        SignalKind::terminate(),
        SignalKind::hangup(),
        SignalKind::quit(),
    ];
    let mut streams: Vec<_> = kinds.into_iter().filter_map(|k| signal(k).ok()).collect();
    tokio::spawn(async move {
        for round in 0..2 {
            let any = any_signal(&mut streams);
            any.await;
            if round == 0 {
                eprintln!("hive: interrupted; closing seats (signal again to kill them now)");
                stop.cancel();
            } else {
                eprintln!("hive: killing seats");
                force.cancel();
            }
        }
    });
}

/// Resolves when any of `streams` receives a signal.
async fn any_signal(streams: &mut [tokio::signal::unix::Signal]) {
    std::future::poll_fn(|cx| {
        for stream in streams.iter_mut() {
            if stream.poll_recv(cx).is_ready() {
                return std::task::Poll::Ready(());
            }
        }
        std::task::Poll::Pending
    })
    .await
}

async fn run(pb: &Playbook, options: RunOptions) -> ExitCode {
    let stop = CancellationToken::new();
    watch_signals(stop.clone(), options.force.clone());
    match hive_core::run(pb, options, stop).await {
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
        Ok(summary) => {
            println!("run: {}", summary.run_dir.display());
            if let Some(report) = &summary.report {
                println!("report: {}", report.display());
            }
            match summary.stop_reason {
                StopReason::Completed => ExitCode::SUCCESS,
                StopReason::Interrupted => {
                    println!("stop: interrupted");
                    ExitCode::from(130)
                }
                _ => {
                    println!(
                        "stop: error: {}",
                        summary.error.as_deref().unwrap_or("unknown")
                    );
                    ExitCode::FAILURE
                }
            }
        }
    }
}
