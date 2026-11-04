//! Variables from a file, so secrets never need the command line.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::playbook::toml_to_json;

/// Reads `path` as JSON (`.json`) or TOML (anything else); the top level
/// must be a table whose values are strings, tables, or flags and numbers
/// (kept as strings). On unix a file that group or others can read is
/// refused.
pub fn load_var_file(path: &Path) -> Result<BTreeMap<String, Value>, String> {
    let shown = path.display();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path)
            .map_err(|e| format!("var file {shown}: {e}"))?
            .permissions()
            .mode();
        if mode & 0o077 != 0 {
            return Err(format!(
                "var file {shown} is readable or writable by group or others (mode {:o}); chmod 600 it",
                mode & 0o777
            ));
        }
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("var file {shown}: {e}"))?;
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
    let mut vars = BTreeMap::new();
    for (key, value) in map {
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
        vars.insert(key, value);
    }
    Ok(vars)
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
    }
}
