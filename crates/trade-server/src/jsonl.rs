//! Files of one JSON value a line: a data folder's ledger (`experiments.jsonl`) and reading
//! cache (`readings.jsonl`), and the labels (`fixtures/reading_labels.jsonl`). They are the
//! record, and they are only added to, so a bad write must not cost what was there before. A
//! line is added at the end in one write, after a line break if the file does not end with
//! one (a file joined by hand may not); a file that has to be written again as a whole is
//! written beside it first and then takes its place. A line that cannot be read is an error
//! that names the file and the line: never skipped.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Every line of `path` that is not blank, as written and as read, in order. No file means
/// no lines; a file that cannot be read, or a line that is not a `T`, is an error.
pub fn lines<T: DeserializeOwned>(path: &Path) -> Result<Vec<(String, T)>, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let mut read = Vec::new();
    for (k, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let value =
            serde_json::from_str(line).map_err(|e| format!("{}:{}: {e}", path.display(), k + 1))?;
        read.push((line.to_string(), value));
    }
    Ok(read)
}

/// What every line of `path` says; see [`lines`].
pub fn values<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, String> {
    Ok(lines(path)?.into_iter().map(|(_, value)| value).collect())
}

/// Add `lines` at the end of `path`, made if it is not there, in one write.
pub fn append(path: &Path, lines: &[String]) -> Result<(), String> {
    let named = |e: std::io::Error| format!("{}: {e}", path.display());
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .open(path)
        .map_err(named)?;
    let mut text = String::new();
    if file.metadata().map_err(named)?.len() > 0 {
        let mut last = [0_u8];
        file.seek(SeekFrom::End(-1)).map_err(named)?;
        file.read_exact(&mut last).map_err(named)?;
        if last[0] != b'\n' {
            text.push('\n');
        }
    }
    for line in lines {
        text.push_str(line);
        text.push('\n');
    }
    file.write_all(text.as_bytes()).map_err(named)
}

/// Write `text` as the whole of `path`, so that `path` is never left half written.
pub fn replace(path: &Path, text: &str) -> Result<(), String> {
    let mut beside = PathBuf::from(path).into_os_string();
    beside.push(".new");
    let beside = PathBuf::from(beside);
    std::fs::write(&beside, text).map_err(|e| format!("{}: {e}", beside.display()))?;
    std::fs::rename(&beside, path).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("jsonl-{name}-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path
    }

    #[test]
    fn a_line_is_added_after_the_last_one_even_when_it_lacks_its_break() {
        let path = scratch("append");
        append(&path, &[r#"{"n":1}"#.into()]).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"n\":1}\n");
        // A file joined by hand, with no break after its last line.
        std::fs::write(&path, "{\"n\":1}\n{\"n\":2}").unwrap();
        append(&path, &[r#"{"n":3}"#.into(), r#"{"n":4}"#.into()]).unwrap();
        let read: Vec<Value> = values(&path).unwrap();
        assert_eq!(
            read.iter()
                .map(|v| v["n"].as_i64().unwrap())
                .collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_line_that_cannot_be_read_is_named_not_skipped() {
        let path = scratch("bad");
        assert!(
            values::<Value>(&path).unwrap().is_empty(),
            "no file is no lines"
        );
        std::fs::write(&path, "{\"n\":1}\n\n{\"n\":2}{\"n\":3}\n").unwrap();
        let error = values::<Value>(&path).unwrap_err();
        assert!(
            error.starts_with(&format!("{}:3: ", path.display())),
            "{error}"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_file_written_again_keeps_its_lines_as_written() {
        let path = scratch("replace");
        std::fs::write(&path, "{\"n\": 1}\n").unwrap();
        let kept: Vec<(String, Value)> = lines(&path).unwrap();
        assert_eq!(kept[0].0, "{\"n\": 1}", "the spacing as written");
        replace(&path, "{\"n\": 2}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"n\": 2}\n");
        let mut beside = path.clone().into_os_string();
        beside.push(".new");
        assert!(!PathBuf::from(beside).exists());
        let _ = std::fs::remove_file(&path);
    }
}
