//! Variables from a file, so secrets never need the command line.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use serde_json::Value;

use crate::playbook::toml_to_json;

/// A var file's vars, and every value in it that was written as a string.
#[derive(Debug, Clone, Default)]
pub struct VarFile {
    pub vars: BTreeMap<String, Value>,
    /// `(dotted key, value)` for every string, inside tables and lists too,
    /// in file order; flags and numbers are not listed.
    pub strings: Vec<(String, String)>,
}

/// Reads `path` as JSON (`.json`) or TOML (anything else); the top level
/// must be a table whose values are strings, tables, or flags and numbers
/// (kept as strings). On unix the file must be owned by the effective user
/// and unreadable by group and others; it is checked on the open handle.
pub fn load_var_file(path: &Path) -> Result<BTreeMap<String, Value>, String> {
    read_var_file(path).map(|file| file.vars)
}

/// [`load_var_file`], also listing the values written as strings.
pub fn read_var_file(path: &Path) -> Result<VarFile, String> {
    let shown = path.display();
    let mut file = std::fs::File::open(path).map_err(|e| format!("var file {shown}: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("var file {shown}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("var file {shown} is not a regular file"));
    }
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        check_private(&meta, path, me)?;
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|e| format!("var file {shown}: {e}"))?;
    let value = if path.extension().is_some_and(|e| e == "json") {
        serde_json::from_str::<Value>(&text).map_err(|e| format!("var file {shown}: {e}"))?
    } else {
        let table: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| format!("var file {shown}: {}", e.message()))?;
        toml_to_json(&toml::Value::Table(table))
    };
    let Value::Object(map) = value else {
        return Err(format!("var file {shown}: the top level must be a table"));
    };
    let mut out = VarFile::default();
    for (key, value) in map {
        strings(&key, &value, &mut out.strings);
        let value = match value {
            Value::String(_) | Value::Object(_) => value,
            Value::Bool(b) => Value::String(b.to_string()),
            Value::Number(n) => Value::String(n.to_string()),
            _ => {
                return Err(format!(
                    "var file {shown}: {key} must be a string, a flag, a number or a table"
                ));
            }
        };
        out.vars.insert(key, value);
    }
    Ok(out)
}

fn strings(at: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::String(s) => out.push((at.to_string(), s.clone())),
        Value::Object(map) => {
            for (k, v) in map {
                strings(&format!("{at}.{k}"), v, out);
            }
        }
        Value::Array(items) => {
            for (i, v) in items.iter().enumerate() {
                strings(&format!("{at}.{i}"), v, out);
            }
        }
        _ => {}
    }
}

/// Refuses a file not owned by `owner` or open to group or others.
#[cfg(unix)]
fn check_private(meta: &std::fs::Metadata, path: &Path, owner: u32) -> Result<(), String> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let shown = path.display();
    if meta.uid() != owner {
        return Err(format!(
            "var file {shown} is owned by uid {}, not by you (uid {owner})",
            meta.uid()
        ));
    }
    let mode = meta.permissions().mode();
    if mode & 0o077 != 0 {
        return Err(format!(
            "var file {shown} is readable or writable by group or others (mode {:o}); chmod 600 it",
            mode & 0o777
        ));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn write(dir: &Path, name: &str, text: &str, mode: u32) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, text).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn reads_toml_and_json_with_tables() {
        let dir = tempfile::tempdir().unwrap();
        let toml = write(
            dir.path(),
            "v.toml",
            "token = \"s3cret\"\n[facet]\na = \"speed\"\nb = \"cost\"\n",
            0o600,
        );
        let vars = load_var_file(&toml).unwrap();
        assert_eq!(vars["token"], "s3cret");
        assert_eq!(vars["facet"]["b"], "cost");
        let json = write(
            dir.path(),
            "v.json",
            r#"{"x": "1", "o": {"k": "v"}}"#,
            0o400,
        );
        assert_eq!(load_var_file(&json).unwrap()["o"]["k"], "v");
    }

    #[test]
    fn flags_and_numbers_become_strings() {
        let dir = tempfile::tempdir().unwrap();
        let toml = write(
            dir.path(),
            "f.toml",
            "skeptic = true\nrounds = 3\nratio = 0.5\n",
            0o600,
        );
        let vars = load_var_file(&toml).unwrap();
        assert_eq!(vars["skeptic"], "true");
        assert_eq!(vars["rounds"], "3");
        assert_eq!(vars["ratio"], "0.5");
        let json = write(dir.path(), "f.json", r#"{"skeptic": false, "n": 2}"#, 0o600);
        let vars = load_var_file(&json).unwrap();
        assert_eq!(vars["skeptic"], "false");
        assert_eq!(vars["n"], "2");
    }

    #[test]
    fn refuses_shared_files_and_bad_shapes() {
        let dir = tempfile::tempdir().unwrap();
        for mode in [0o640, 0o604, 0o644, 0o660] {
            let path = write(dir.path(), "open.toml", "a = \"b\"", mode);
            let err = load_var_file(&path).unwrap_err();
            assert!(err.contains("chmod 600"), "{mode:o}: {err}");
        }
        let list = write(dir.path(), "l.json", "[1]", 0o600);
        assert!(load_var_file(&list).unwrap_err().contains("top level"));
        let list = write(dir.path(), "a.toml", "a = [1]", 0o600);
        let err = load_var_file(&list).unwrap_err();
        assert!(err.contains("string, a flag, a number or a table"), "{err}");
        let missing = load_var_file(&dir.path().join("none.toml")).unwrap_err();
        assert!(missing.contains("none.toml"), "{missing}");
        let err = load_var_file(dir.path()).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
    }

    #[test]
    fn a_file_owned_by_someone_else_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "v.toml", "a = \"b\"", 0o600);
        let file = std::fs::File::open(&path).unwrap();
        let meta = file.metadata().unwrap();
        // SAFETY: geteuid has no preconditions.
        let me = unsafe { libc::geteuid() };
        assert!(check_private(&meta, &path, me).is_ok());
        let err = check_private(&meta, &path, me.wrapping_add(1)).unwrap_err();
        assert!(err.contains("owned by uid"), "{err}");
    }

    #[test]
    fn only_values_written_as_strings_are_listed_as_strings() {
        let dir = tempfile::tempdir().unwrap();
        let toml = write(
            dir.path(),
            "s.toml",
            "key = \"12345678901\"\nnan = \"NaN\"\nflag = true\nn = 3\n[seat]\na = \"seat-a-key\"\nb = 7\non = false\n",
            0o600,
        );
        let file = read_var_file(&toml).unwrap();
        assert_eq!(
            file.strings,
            vec![
                ("key".to_string(), "12345678901".to_string()),
                ("nan".to_string(), "NaN".to_string()),
                ("seat.a".to_string(), "seat-a-key".to_string()),
            ]
        );
        assert_eq!(file.vars["flag"], "true");
        let json = write(
            dir.path(),
            "s.json",
            r#"{"key": "000111", "n": 4, "t": {"x": "1.5", "y": 1.5, "z": null}}"#,
            0o600,
        );
        let file = read_var_file(&json).unwrap();
        assert_eq!(
            file.strings,
            vec![
                ("key".to_string(), "000111".to_string()),
                ("t.x".to_string(), "1.5".to_string()),
            ]
        );
    }
}
