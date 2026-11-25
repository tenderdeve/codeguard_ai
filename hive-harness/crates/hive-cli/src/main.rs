//! `hive`: validate, dry-run, run and serve multi-agent playbooks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};
use hive_core::{
    DryRunOptions, Playbook, ResumeOptions, RunError, RunOptions, RunSummary, StopReason,
    Validation,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

#[derive(Parser)]
#[command(name = "hive", about = "Run multi-agent playbooks over ACP")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check a playbook: schema, seats, phase references and template variables.
    Validate {
        playbook: PathBuf,
        #[command(flatten)]
        vars: VarArgs,
    },
    /// Print the resolved seats and every prompt, without starting any agent.
    DryRun {
        playbook: PathBuf,
        #[arg(long)]
        workspace: Option<PathBuf>,
        /// Replaces the playbook's brief.
        #[arg(long)]
        brief: Option<String>,
        #[command(flatten)]
        vars: VarArgs,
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
        #[command(flatten)]
        vars: VarArgs,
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
    /// Continue an interrupted run from its last checkpoint; the phase that
    /// was running starts again. Supply the same --var/--var-file values.
    Resume {
        run_dir: PathBuf,
        /// The playbook, when it is no longer at the path the run recorded;
        /// it must be byte-identical.
        #[arg(long)]
        playbook: Option<PathBuf>,
        #[command(flatten)]
        vars: VarArgs,
        #[arg(long)]
        quiet: bool,
    },
    /// Start a new run that reuses a run's work before phase --from and plays
    /// the rest with another playbook (same phases before --from).
    Replay {
        run_dir: PathBuf,
        #[arg(long)]
        from: String,
        #[arg(long)]
        playbook: PathBuf,
        #[command(flatten)]
        vars: VarArgs,
        /// The new run goes to <out>/<UTC stamp>-<playbook name>; default: next
        /// to the source run.
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        quiet: bool,
    },
    /// Serve an MCP endpoint (streamable HTTP) that lists playbooks and
    /// starts, watches and cancels runs.
    ServeMcp {
        /// Directory searched for playbooks (repeatable); only these can be run.
        #[arg(long = "playbooks", required = true)]
        playbooks: Vec<PathBuf>,
        /// Run directories go here; existing ones are indexed at startup.
        #[arg(long, default_value = "runs")]
        out: PathBuf,
        /// Refuse workspaces outside this directory; relative workspaces resolve under it.
        #[arg(long)]
        workspace_root: Option<PathBuf>,
        /// Runs allowed at the same time.
        #[arg(long, default_value_t = 1)]
        max_concurrent: usize,
        #[arg(long, default_value = "127.0.0.1")]
        bind: std::net::IpAddr,
        #[arg(long, default_value_t = hive_serve::DEFAULT_PORT)]
        port: u16,
        /// Bearer token clients must send (at least 16 characters).
        #[arg(long, env = "HIVE_SERVE_TOKEN", hide_env_values = true)]
        token: Option<String>,
        /// Extra Host header value to accept besides loopback (repeatable).
        #[arg(long = "allow-host")]
        allowed_hosts: Vec<String>,
        /// Browser Origin to accept, e.g. http://localhost:3000 (repeatable);
        /// any other Origin is refused.
        #[arg(long = "allow-origin")]
        allowed_origins: Vec<String>,
        /// TOML or JSON table of operator vars bound into every run (repeatable;
        /// later files win), readable only by you. Read once at startup; clients
        /// can never set them and their values are run secrets.
        #[arg(long = "var-file")]
        var_files: Vec<PathBuf>,
    },
}

#[derive(clap::Args)]
struct VarArgs {
    /// Template variable or flag, KEY=VALUE (repeatable); wins over --var-file.
    #[arg(long = "var", value_parser = parse_var)]
    vars: Vec<(String, String)>,
    /// TOML or JSON table of variables (strings or tables), readable only by you.
    #[arg(long = "var-file")]
    var_file: Option<PathBuf>,
}

impl VarArgs {
    fn collect(self) -> Result<BTreeMap<String, Value>, String> {
        let mut vars = match &self.var_file {
            Some(path) => hive_core::load_var_file(path)?,
            None => BTreeMap::new(),
        };
        vars.extend(self.vars.into_iter().map(|(k, v)| (k, Value::String(v))));
        Ok(vars)
    }
}

fn parse_var(text: &str) -> Result<(String, String), String> {
    let (k, v) = text
        .split_once('=')
        .ok_or_else(|| format!("expected KEY=VALUE, got {text:?}"))?;
    Ok((k.trim().to_string(), v.to_string()))
}

/// Loads `path`, binds `vars` (dropping seats and phases whose `when` flag
/// is off) and validates the result.
fn load(path: &Path, vars: VarArgs) -> Result<(Playbook, Validation), ExitCode> {
    let vars = vars.collect().map_err(|e| {
        eprintln!("error: {e}");
        ExitCode::from(2)
    })?;
    load_bound(path, vars)
}

fn load_bound(
    path: &Path,
    vars: BTreeMap<String, Value>,
) -> Result<(Playbook, Validation), ExitCode> {
    let playbook = Playbook::load(path)
        .map_err(|e| {
            eprintln!("error: {e}");
            ExitCode::from(2)
        })?
        .bind(vars);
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

fn main() -> ExitCode {
    let version: &'static str = Box::leak(
        format!(
            "{} ({})",
            env!("CARGO_PKG_VERSION"),
            hive_core::telemetry::GIT_REV
        )
        .into_boxed_str(),
    );
    let matches = Cli::command().version(version).get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    // SAFETY: no other thread exists yet; the runtime starts below.
    unsafe { std::env::remove_var("HIVE_SERVE_TOKEN") };
    match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime.block_on(dispatch(cli)),
        Err(err) => {
            eprintln!("error: cannot start the async runtime: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn dispatch(cli: Cli) -> ExitCode {
    match cli.command {
        Command::Validate { playbook, vars } => match load(&playbook, vars) {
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
        } => match load(&playbook, vars) {
            Ok((pb, _)) => {
                print!(
                    "{}",
                    hive_core::dry_run(
                        &pb,
                        &DryRunOptions {
                            workspace: workspace.as_deref(),
                            brief: brief.as_deref(),
                            vars: &BTreeMap::new(),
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
            let (pb, _) = match load(&playbook, vars) {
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
                vars: BTreeMap::new(),
                secrets: Vec::new(),
                echo: !quiet,
                force: CancellationToken::new(),
            };
            let stop = CancellationToken::new();
            watch_signals(stop.clone(), options.force.clone());
            finish(hive_core::run(&pb, options, stop).await)
        }
        Command::Resume {
            run_dir,
            playbook,
            vars,
            quiet,
        } => {
            let Some(saved) = hive_core::checkpoint::latest(&run_dir) else {
                eprintln!(
                    "error: {}: no checkpoint under state/; nothing to resume",
                    run_dir.display()
                );
                return ExitCode::from(2);
            };
            let vars = match vars.collect() {
                Ok(vars) => vars,
                Err(e) => {
                    eprintln!("error: {e}");
                    return ExitCode::from(2);
                }
            };
            let problems = hive_core::checkpoint::var_problems(&saved, &vars, false);
            if !problems.is_empty() {
                for problem in problems {
                    eprintln!("error: cannot resume {}: {problem}", run_dir.display());
                }
                return ExitCode::from(2);
            }
            let path = playbook.unwrap_or(saved.playbook.path);
            let (pb, _) = match load_bound(&path, vars) {
                Ok(loaded) => loaded,
                Err(code) => return code,
            };
            let options = ResumeOptions {
                echo: !quiet,
                ..Default::default()
            };
            let stop = CancellationToken::new();
            watch_signals(stop.clone(), options.force.clone());
            finish(hive_core::resume(&pb, &run_dir, options, stop).await)
        }
        Command::Replay {
            run_dir,
            from,
            playbook,
            vars,
            out,
            quiet,
        } => {
            let (pb, _) = match load(&playbook, vars) {
                Ok(loaded) => loaded,
                Err(code) => return code,
            };
            let out = out
                .or_else(|| run_dir.parent().map(Path::to_path_buf))
                .unwrap_or_else(|| PathBuf::from("runs"));
            let options = ResumeOptions {
                echo: !quiet,
                ..Default::default()
            };
            let stop = CancellationToken::new();
            watch_signals(stop.clone(), options.force.clone());
            let new_dir = hive_core::run_dir(&out, &pb);
            finish(hive_core::replay(&pb, &run_dir, &from, new_dir, options, stop).await)
        }
        Command::ServeMcp {
            playbooks,
            out,
            workspace_root,
            max_concurrent,
            bind,
            port,
            token,
            allowed_hosts,
            allowed_origins,
            var_files,
        } => {
            let config = hive_serve::ServeConfig {
                playbooks,
                out,
                workspace_root,
                max_concurrent,
                var_files,
            };
            let listen = hive_serve::ListenConfig {
                bind,
                port,
                token: token.unwrap_or_default(),
                allowed_hosts,
                allowed_origins,
            };
            serve(config, listen).await
        }
    }
}

/// Serves until the first signal, then stops every run cleanly; a second
/// signal kills seats that are still closing.
async fn serve(config: hive_serve::ServeConfig, listen: hive_serve::ListenConfig) -> ExitCode {
    let stop = CancellationToken::new();
    let force = CancellationToken::new();
    watch_signals(stop.clone(), force.clone());
    let server = match hive_serve::HiveServer::bind(config, listen).await {
        Ok(server) => server,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(2);
        }
    };
    println!("hive serve-mcp: {}", server.url());
    let indexed = server.runs().run_ids().len();
    if indexed > 0 {
        eprintln!("hive: indexed {indexed} earlier run(s)");
    }
    stop.cancelled().await;
    let live = server.runs().running();
    if live > 0 {
        eprintln!("hive: stopping {live} run(s)");
    }
    server.shutdown(force).await;
    ExitCode::SUCCESS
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

fn finish(result: Result<RunSummary, RunError>) -> ExitCode {
    match result {
        Err(err @ (RunError::Resume { .. } | RunError::Replay { .. })) => {
            eprintln!("error: {err}");
            ExitCode::from(2)
        }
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
