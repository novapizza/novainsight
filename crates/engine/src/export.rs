//! Writes everything a query returns to a file, a batch at a time.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::sql::{Column, Database, Event, Row, SqlError, Transaction, Trouble};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Format {
    /// `safe` puts an apostrophe before text that a spreadsheet would run.
    Csv { safe: bool },
    Json,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported {
    pub rows: u64,
    pub elapsed_ms: f64,
    pub transaction: Transaction,
}

/// Runs a query that only reads, and puts all of its rows in a file. The file
/// appears when it's complete, so one that was there stays until then.
/// `progress` is told how many rows there are so far.
pub async fn export(db: &Database, sql: &str, limit: Duration, path: &Path, format: Format, mut progress: impl FnMut(u64) + Send) -> Result<Exported, SqlError> {
    let failed = |e: io::Error| SqlError::new(Trouble::Failed, format!("{} can’t be written: {e}", path.display()));
    let part = Part::new(path).map_err(failed)?;
    let mut sheet = Sheet::new(BufWriter::with_capacity(256 * 1024, &part.file), format);
    let mut wrong: Option<SqlError> = None;
    let done = db
        .read_all(sql, limit, |e| {
            if wrong.is_some() {
                return;
            }
            let r = match e {
                Event::Columns(_) if sheet.started() => Err(SqlError::new(Trouble::Failed, "This returns several results. Export one of them at a time.")),
                Event::Columns(c) => sheet.columns(&c).map_err(failed),
                Event::Rows(r) => sheet.rows(&r).map_err(failed).inspect(|()| progress(sheet.count)),
            };
            if let Err(e) = r {
                wrong = Some(e);
                // Nothing that follows could be kept.
                db.stop();
            }
        })
        .await;
    if let Some(e) = wrong {
        let transaction = done.map_or_else(|e| e.transaction, |o| o.transaction);
        return Err(SqlError { transaction, ..e });
    }
    let done = done?;
    let lost = |e: SqlError| SqlError { transaction: done.transaction, ..e };
    if !sheet.started() {
        return Err(lost(SqlError::new(Trouble::Failed, "This query returns no columns, so there’s nothing to export.")));
    }
    let rows = sheet.count;
    sheet.finish().and_then(|()| part.keep(path)).map_err(|e| lost(failed(e)))?;
    Ok(Exported { rows, elapsed_ms: done.elapsed_ms, transaction: done.transaction })
}

/// A file next to the one it's going to be. Deleted unless it's kept.
struct Part {
    file: File,
    path: PathBuf,
    kept: bool,
}

impl Part {
    fn new(path: &Path) -> io::Result<Self> {
        let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?.to_string_lossy();
        for n in 0..100 {
            let path = path.with_file_name(format!("{name}.{n}.part"));
            match File::create_new(&path) {
                Ok(file) => return Ok(Self { file, path, kept: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }

    fn keep(mut self, path: &Path) -> io::Result<()> {
        // Some disks only say here that they're full.
        self.file.sync_all()?;
        std::fs::rename(&self.path, path)?;
        self.kept = true;
        Ok(())
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

enum Kind {
    Text,
    Number,
    Bool,
    Json,
}

struct Sheet<W: Write> {
    out: W,
    format: Format,
    /// Names as they're written: quoted, and in JSON each only once.
    columns: Vec<(String, Kind)>,
    count: u64,
}

impl<W: Write> Sheet<W> {
    fn new(out: W, format: Format) -> Self {
        Self { out, format, columns: Vec::new(), count: 0 }
    }

    fn started(&self) -> bool {
        !self.columns.is_empty()
    }

    fn columns(&mut self, columns: &[Column]) -> io::Result<()> {
        let mut used = HashSet::new();
        for (i, c) in columns.iter().enumerate() {
            let kind = match c.kind.as_str() {
                "bool" | "bit" | "bitn" if !c.numeric => Kind::Bool,
                "json" | "jsonb" => Kind::Json,
                _ if c.numeric => Kind::Number,
                _ => Kind::Text,
            };
            let name = match self.format {
                Format::Csv { safe } => csv(&c.name, safe),
                // The second of two equal names would replace the first.
                Format::Json => {
                    let base = if c.name.is_empty() { format!("column{}", i + 1) } else { c.name.clone() };
                    let name = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}_{n}") }).find(|n| !used.contains(n)).expect("a free name");
                    used.insert(name.clone());
                    serde_json::to_string(&name)?
                }
            };
            self.columns.push((name, kind));
        }
        match self.format {
            // Excel takes a file without this mark for an old character set.
            Format::Csv { .. } => {
                let names: Vec<&str> = self.columns.iter().map(|(n, _)| n.as_str()).collect();
                write!(self.out, "\u{feff}{}\r\n", names.join(","))
            }
            Format::Json => self.out.write_all(b"["),
        }
    }

    fn rows(&mut self, rows: &[Row]) -> io::Result<()> {
        for row in rows {
            match self.format {
                Format::Csv { safe } => {
                    for (i, (value, (_, kind))) in row.iter().zip(&self.columns).enumerate() {
                        if i > 0 {
                            self.out.write_all(b",")?;
                        }
                        // Nothing at all is NULL, and "" is empty text.
                        if let Some(v) = value {
                            self.out.write_all(csv(v, safe && !matches!(kind, Kind::Number)).as_bytes())?;
                        }
                    }
                    self.out.write_all(b"\r\n")?;
                }
                Format::Json => {
                    self.out.write_all(if self.count == 0 { b"\n{" } else { b",\n{" })?;
                    for (i, (value, (name, kind))) in row.iter().zip(&self.columns).enumerate() {
                        write!(self.out, "{}{name}:", if i > 0 { "," } else { "" })?;
                        json(&mut self.out, value.as_deref(), kind)?;
                    }
                    self.out.write_all(b"}")?;
                }
            }
            self.count += 1;
        }
        Ok(())
    }

    fn finish(mut self) -> io::Result<()> {
        if self.format == Format::Json {
            self.out.write_all(b"\n]\n")?;
        }
        self.out.flush()
    }
}

fn csv(v: &str, safe: bool) -> String {
    let v = if safe { disarm(v) } else { v.into() };
    if v.is_empty() || v.contains(['"', ',', ';', '\t', '\r', '\n']) || v.starts_with(' ') || v.ends_with(' ') { format!("\"{}\"", v.replace('"', "\"\"")) } else { v }
}

/// Puts an apostrophe before every part that would run. Where Excel separates
/// with semicolons, a comma doesn't start a field, so the quote after it means
/// nothing and the value is cut at its own semicolons, tabs and line ends.
fn disarm(v: &str) -> String {
    let mut out = String::with_capacity(v.len() + 1);
    for (i, part) in v.split_inclusive([';', '\t', '\r', '\n']).enumerate() {
        // Quotes there are field quotes to such a reader.
        let text = part.trim_end_matches([';', '\t', '\r', '\n']);
        if is_formula(if i == 0 { text } else { text.trim_start_matches(|c: char| c == '"' || c.is_whitespace()) }) {
            out.push('\'');
        }
        out.push_str(part);
    }
    out
}

/// Whether a spreadsheet would run this text. `src/sql.ts` has the same rule for copying.
fn is_formula(v: &str) -> bool {
    let v = v.trim_start();
    match v.chars().next() {
        Some('=' | '@') => true,
        // Numbers, also those of telephones, are fine.
        Some('+' | '-') => !v[1..].chars().all(|c| c.is_ascii_digit() || c.is_whitespace() || ".,:()eE+-".contains(c)),
        _ => false,
    }
}

fn json(out: &mut impl Write, value: Option<&str>, kind: &Kind) -> io::Result<()> {
    let Some(v) = value else { return out.write_all(b"null") };
    let raw = match kind {
        Kind::Bool => match v {
            "t" | "1" => Some("true"),
            "f" | "0" => Some("false"),
            _ => None,
        },
        // `NaN` and `$5.00` aren't numbers in JSON.
        Kind::Number => Some(v).filter(|v| v.starts_with(|c: char| c == '-' || c.is_ascii_digit()) && serde_json::from_str::<&RawValue>(v).is_ok()),
        Kind::Json => Some(v).filter(|v| serde_json::from_str::<&RawValue>(v).is_ok()),
        Kind::Text => None,
    };
    match raw {
        Some(raw) => out.write_all(raw.as_bytes()),
        None => Ok(serde_json::to_writer(out, v)?),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(format: Format, columns: &[(&str, &str, bool)], rows: &[&[Option<&str>]]) -> String {
        let mut out = Vec::new();
        let mut s = Sheet::new(&mut out, format);
        s.columns(&columns.iter().map(|(n, k, numeric)| Column { name: (*n).into(), kind: (*k).into(), numeric: *numeric, table: None, num: None }).collect::<Vec<_>>()).unwrap();
        s.rows(&rows.iter().map(|r| r.iter().map(|v| v.map(Into::into)).collect()).collect::<Vec<_>>()).unwrap();
        s.finish().unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn csv_keeps_what_the_values_are() {
        let columns = [("id", "int4", true), ("a \"b\"", "text", false)];
        let rows: &[&[Option<&str>]] = &[&[Some("-1"), Some("Đà Lạt, VN")], &[None, None], &[Some("2"), Some("")], &[Some("3"), Some("x\r\n\"y\"")], &[Some("4"), Some("=1+1")]];
        assert_eq!(write(Format::Csv { safe: true }, &columns, rows), "\u{feff}id,\"a \"\"b\"\"\"\r\n-1,\"Đà Lạt, VN\"\r\n,\r\n2,\"\"\r\n3,\"x\r\n\"\"y\"\"\"\r\n4,'=1+1\r\n");
        assert!(write(Format::Csv { safe: false }, &columns, rows).ends_with("4,=1+1\r\n"));
        for (v, safe) in [
            ("x;=1+1;y", "\"x;'=1+1;y\""),
            ("x; \"=1+1\"", "\"x;' \"\"=1+1\"\"\""),
            ("x\r\n@SUM(1)", "\"x\r\n'@SUM(1)\""),
            ("=1;=2", "\"'=1;'=2\""),
            ("a; b;-5;c=d, =e", "\"a; b;-5;c=d, =e\""),
        ] {
            assert_eq!(csv(v, true), safe);
        }
        for v in ["=1", "@SUM(1)", "+cmd|x", "-x", "\t=1"] {
            assert!(is_formula(v), "{v}");
        }
        for v in ["-7.5", "+45 12 34 56 78", "a=b", "", "-"] {
            assert!(!is_formula(v), "{v}");
        }
    }

    #[test]
    fn json_keeps_types_and_every_column() {
        let columns = [("n", "numeric", true), ("n", "float8", true), ("", "text", false), ("n_2", "bool", false), ("j", "jsonb", false)];
        let rows: &[&[Option<&str>]] = &[&[Some("12345678901234567890.10"), Some("NaN"), Some("a\"\n"), Some("t"), Some("{\"a\": [1]}")], &[None, Some("1e+20"), Some("=1"), Some("f"), Some("{broken")]];
        let text = write(Format::Json, &columns, rows);
        assert_eq!(text, "[\n{\"n\":12345678901234567890.10,\"n_2\":\"NaN\",\"column3\":\"a\\\"\\n\",\"n_2_2\":true,\"j\":{\"a\": [1]}},\n{\"n\":null,\"n_2\":1e+20,\"column3\":\"=1\",\"n_2_2\":false,\"j\":\"{broken\"}\n]\n");
        assert!(serde_json::from_str::<serde_json::Value>(&text).is_ok());
        assert_eq!(write(Format::Json, &columns, &[]), "[\n]\n");
    }

    #[test]
    fn a_file_appears_when_its_done() {
        let path = std::env::temp_dir().join(format!("nova-part-{}.csv", std::process::id()));
        std::fs::write(&path, "old").unwrap();
        let part = Part::new(&path).unwrap();
        let other = part.path.clone();
        (&part.file).write_all(b"half").unwrap();
        drop(part);
        assert!(!other.exists() && std::fs::read(&path).unwrap() == b"old");
        let part = Part::new(&path).unwrap();
        (&part.file).write_all(b"new").unwrap();
        part.keep(&path).unwrap();
        assert!(!other.exists() && std::fs::read(&path).unwrap() == b"new");
        std::fs::remove_file(path).unwrap();
    }
}
