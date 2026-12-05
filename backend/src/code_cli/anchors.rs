use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context};
use serde_json::{json, Value};

use crate::code_intel::{
    indexer::hash_bytes,
    parser::{SourceLanguage, SourceParser},
    shape,
};

fn cache_file(path: &Path) -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| Path::new(&p).join(".cache")))
        .context("no workspace cache directory")?;
    let pty = std::env::var("SULION_PTY_ID").unwrap_or_default();
    let dir = base
        .join("sulion/code-reads")
        .join(hash_bytes(pty.as_bytes()));
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)?;
    Ok(dir.join(hash_bytes(
        path.canonicalize()?.as_os_str().as_encoded_bytes(),
    )))
}

pub(super) fn remember(report: &Value) -> anyhow::Result<()> {
    let root = report["root"]["path"]
        .as_str()
        .context("pack response omitted the root")?;
    let path = report["path"]
        .as_str()
        .or_else(|| report["bundle"]["target"]["range"]["path"].as_str())
        .context("pack response omitted the file path")?;
    let path = Path::new(root).join(path);
    let bytes = fs::read(&path)?;
    ensure!(
        report["snapshot"] == hash_bytes(&bytes),
        "workspace file changed since the read"
    );
    let cache = cache_file(&path)?;
    let mut tmp = tempfile::NamedTempFile::new_in(cache.parent().unwrap())?;
    tmp.write_all(&bytes)?;
    tmp.persist(cache)?;
    Ok(())
}

fn expand(path: &Path, snapshot: &str, edits: &mut Value) -> anyhow::Result<()> {
    let hunks = edits
        .as_array_mut()
        .context("expected a list of edit hunks")?;
    if hunks.iter().all(|h| h.get("old").is_some()) {
        return Ok(());
    }
    let mut source = fs::read_to_string(path)?;
    if hash_bytes(source.as_bytes()) != snapshot {
        source = fs::read_to_string(cache_file(path)?).unwrap_or_default();
        ensure!(
            hash_bytes(source.as_bytes()) == snapshot,
            "snapshot unavailable; reread the requested selection with pack"
        );
    }
    let lines: Vec<_> = source.lines().collect();
    let (blocks, symbols) = if hunks.iter().any(|h| h.get("block").is_some()) {
        let lang = SourceLanguage::from_path(path)
            .context("unsupported syntax block; use a line range")?;
        let parsed = SourceParser::default().parse(lang, &source)?;
        let symbols = crate::code_intel::symbols::extract_symbols(
            &parsed,
            &source,
            Path::new("."),
            &path.to_string_lossy(),
        );
        (shape::blocks(&parsed, &source), symbols)
    } else {
        (Vec::new(), Vec::new())
    };
    for h in hunks.iter_mut().filter(|h| h.get("old").is_none()) {
        let (start, end) = if let Some(n) = h.get("block") {
            ensure!(
                h.get("start").is_none() && h.get("end").is_none(),
                "choose a block or a line range"
            );
            let n = n.as_u64().context("block must be an opening line")? as usize;
            let b = shape::enclosing(&blocks, &symbols, &lines, n)
                .filter(|b| b.start == n)
                .with_context(|| format!("no syntax block opens on line {n}"))?;
            ensure!(
                b.whole_lines,
                "block shares a line with adjacent code; select the intended text explicitly"
            );
            (b.start, b.end)
        } else {
            let start = h["start"]
                .as_u64()
                .context("expected start and end lines or a block opener")?
                as usize;
            let end = h["end"]
                .as_u64()
                .context("expected an inclusive end line")? as usize;
            (start, end)
        };
        ensure!(
            start > 0 && start <= end && end <= lines.len(),
            "range {start}-{end} is outside the read"
        );
        ensure!(h["new"].is_string(), "expected replacement text in new");
        h["start"] = json!(start);
        h["old"] = json!(lines[start - 1..end].join("\n") + "\n");
    }
    Ok(())
}

pub(super) fn prepare(args: &[OsString]) -> anyhow::Result<i32> {
    let mut cmd = Command::new("python3");
    cmd.args(["-I", "-c", include_str!("../node_runtime/prepare_edit.py")]);
    let [path, snapshot, input] = args else {
        return Ok(cmd.args(args).status()?.code().unwrap_or(1));
    };
    if path == "-" {
        return Ok(cmd.args(args).status()?.code().unwrap_or(1));
    }
    let mut data = String::new();
    if input == "-" {
        std::io::stdin().read_to_string(&mut data)?;
    } else {
        data = input.to_str().context("invalid hunk JSON")?.to_owned();
    }
    let mut edits: Value = serde_json::from_str(&data)?;
    expand(
        Path::new(path),
        snapshot.to_str().context("invalid snapshot")?,
        &mut edits,
    )?;
    let mut child = cmd
        .arg(path)
        .arg(snapshot)
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()?;
    let write = serde_json::to_writer(
        child
            .stdin
            .take()
            .context("opening native preparation stdin")?,
        &edits,
    );
    let status = child.wait()?;
    if status.success() && write.is_err() {
        bail!("could not send the complete native proposal");
    }
    Ok(status.code().unwrap_or(1))
}
