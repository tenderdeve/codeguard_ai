use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn main() {
    let mut rev = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
    if git(&["status", "--porcelain", "--untracked-files=no"]).is_some() {
        rev.push_str("-dirty");
    }
    println!("cargo:rustc-env=HIVE_GIT_REV={rev}");
    for dir in [
        git(&["rev-parse", "--git-dir"]),
        git(&["rev-parse", "--git-common-dir"]),
    ]
    .into_iter()
    .flatten()
    {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/index");
        println!("cargo:rerun-if-changed={dir}/refs/heads");
        println!("cargo:rerun-if-changed={dir}/packed-refs");
    }
    if let Some(top) = git(&["rev-parse", "--show-toplevel"])
        && let Some(files) = git(&["ls-files"])
    {
        let mut tracked: Vec<&str> = files
            .lines()
            .filter_map(|f| f.split('/').next())
            .collect();
        tracked.sort_unstable();
        tracked.dedup();
        for entry in tracked {
            println!("cargo:rerun-if-changed={top}/{entry}");
        }
    }
    println!("cargo:rerun-if-changed=build.rs");
}
