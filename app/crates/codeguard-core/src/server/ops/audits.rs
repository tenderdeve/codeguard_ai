//! The audit screens' data: which code is being audited, what the audit tools
//! recorded, and the finished report.

use std::path::{Path as FsPath, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::{Path, Query};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AppState;
use crate::error::CodeguardError;
use crate::server::error::Rejection;
use crate::server::ops::{AdminScopedCompany, ScopedCompany, scoped};

const PAGE: usize = 500;
const SWITCH_TIMEOUT: Duration = Duration::from_secs(300);

pub fn router() -> Router<AppState> {
    scoped("/audits", get(list))
        .merge(scoped("/audits/activity", get(activity)))
        .merge(scoped("/audits/target", post(select)))
        .merge(scoped("/audits/{target}/reports/{file}", get(report)))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct AuditsDto {
    current: Option<String>,
    current_path: Option<PathBuf>,
    targets: Vec<String>,
    busy: bool,
}

#[derive(Debug, Deserialize)]
struct ActivityQuery {
    #[serde(default)]
    after: usize,
}

#[derive(Debug, Serialize)]
struct ActivityDto {
    entries: Vec<Value>,
    next: usize,
    more: bool,
}

#[derive(Debug, Deserialize)]
struct SelectBody {
    source: String,
}

fn home() -> Result<PathBuf, CodeguardError> {
    std::env::var_os("CODEGUARD_AUDIT_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| CodeguardError::NotConfigured("This desk has no audit folder.".into()))
}

fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['.', '-'])
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn is_source(source: &str) -> bool {
    is_plain_name(source)
        || source.strip_prefix("https://").is_some_and(|rest| {
            !rest.is_empty() && !rest.contains('@') && !rest.contains(char::is_whitespace)
        })
}

fn read_targets(home: &FsPath) -> (Option<String>, Vec<String>) {
    let current = std::fs::read_to_string(home.join("current-target"))
        .ok()
        .map(|name| name.trim().to_string())
        .filter(|name| is_plain_name(name));
    let mut targets: Vec<String> = std::fs::read_dir(home.join("targets"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_plain_name(name))
        .collect();
    targets.sort();
    (current, targets)
}

fn read_activity(home: &FsPath, after: usize) -> ActivityDto {
    let text = std::fs::read_to_string(home.join("activity.jsonl")).unwrap_or_default();
    let complete = text.rfind('\n').map_or("", |end| &text[..end]);
    let mut lines = complete.lines().skip(after);
    let page: Vec<&str> = lines.by_ref().take(PAGE).collect();
    ActivityDto {
        next: after + page.len(),
        more: lines.next().is_some(),
        entries: page
            .into_iter()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect(),
    }
}

async fn list(company: ScopedCompany) -> Result<Json<AuditsDto>, Rejection> {
    let home = home()?;
    let (current, targets) = read_targets(&home);
    Ok(Json(AuditsDto {
        current_path: current.as_ref().map(|name| home.join("targets").join(name)),
        current,
        targets,
        busy: company.runtime.is_busy(),
    }))
}

async fn activity(
    _company: ScopedCompany,
    Query(query): Query<ActivityQuery>,
) -> Result<Json<ActivityDto>, Rejection> {
    Ok(Json(read_activity(&home()?, query.after)))
}

async fn select(
    admin: AdminScopedCompany,
    Json(body): Json<SelectBody>,
) -> Result<Json<AuditsDto>, Rejection> {
    let home = home()?;
    let source = body.source.trim();
    if !is_source(source) {
        return Err(CodeguardError::InvalidRequest(
            "Give an https:// git address, or the name of code that is already here.".into(),
        )
        .into());
    }
    if admin.runtime.is_busy() {
        return Err(CodeguardError::Conflict(
            "An audit is still running. Wait for it to finish before switching code.".into(),
        )
        .into());
    }
    let run = tokio::process::Command::new("codeguard-target")
        .arg(source)
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(SWITCH_TIMEOUT, run)
        .await
        .map_err(|_| CodeguardError::InvalidRequest("Fetching the code took too long.".into()))?
        .map_err(|error| {
            CodeguardError::NotConfigured(format!("Could not switch code: {error}"))
        })?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason
            .lines()
            .last()
            .unwrap_or("unknown reason")
            .to_string();
        return Err(
            CodeguardError::InvalidRequest(format!("Could not get that code: {reason}")).into(),
        );
    }
    let (current, targets) = read_targets(&home);
    Ok(Json(AuditsDto {
        current_path: current.as_ref().map(|name| home.join("targets").join(name)),
        current,
        targets,
        busy: false,
    }))
}

async fn report(
    _company: ScopedCompany,
    Path(params): Path<std::collections::HashMap<String, String>>,
) -> Result<Response, Rejection> {
    let missing = || CodeguardError::NotFound("That report".into());
    let part = |key: &str| {
        params
            .get(key)
            .filter(|value| is_plain_name(value))
            .ok_or_else(missing)
    };
    let (target, file) = (part("target")?, part("file")?);
    if !file.ends_with(".pdf") {
        return Err(missing().into());
    }
    let folder = home()?.join("targets").join(target).join("audit-report");
    let path = tokio::fs::canonicalize(folder.join(file))
        .await
        .map_err(|_| missing())?;
    let root = tokio::fs::canonicalize(home()?.join("targets").join(target))
        .await
        .map_err(|_| missing())?;
    if !path.starts_with(root) {
        return Err(missing().into());
    }
    let bytes = tokio::fs::read(path).await.map_err(|_| missing())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{target}-{file}\""),
            ),
        ],
        bytes,
    )
        .into_response())
}

#[cfg(test)]
#[path = "audits_tests.rs"]
mod tests;
