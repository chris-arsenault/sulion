use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Keep the compact stream's offsets and read its full sibling only when
/// Antigravity reports truncated fields. Each admission scans forward once.
pub(super) struct FullTranscript {
    path: PathBuf,
    reader: Option<BufReader<File>>,
    line: Vec<u8>,
}

impl FullTranscript {
    pub(super) fn new(compact_path: &Path) -> Self {
        Self {
            path: compact_path.with_file_name("transcript_full.jsonl"),
            reader: None,
            line: Vec::new(),
        }
    }

    /// None leaves the compact cursor at this step. The full file is written
    /// separately and may be missing, incomplete, or behind during a poll.
    pub(super) fn resolve<'a>(
        &'a mut self,
        compact_line: &'a [u8],
    ) -> io::Result<Option<&'a [u8]>> {
        let Ok(compact) = serde_json::from_slice::<Value>(compact_line) else {
            return Ok(Some(compact_line));
        };
        let (Some(step), Some(fields)) = (
            compact["step_index"].as_u64(),
            compact["truncated_fields"]
                .as_array()
                .filter(|fields| !fields.is_empty()),
        ) else {
            return Ok(Some(compact_line));
        };

        if self.reader.is_none() {
            self.reader = Some(BufReader::new(match File::open(&self.path) {
                Ok(file) => file,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(err) => return Err(err),
            }));
        }
        let reader = self.reader.as_mut().unwrap();
        loop {
            self.line.clear();
            reader.read_until(b'\n', &mut self.line)?;
            if self.line.last() != Some(&b'\n') {
                return Ok(None);
            }
            let Ok(full) = serde_json::from_slice::<Value>(&self.line) else {
                continue;
            };
            let Some(full_step) = full["step_index"].as_u64().filter(|index| *index >= step) else {
                continue;
            };
            let matches = full_step == step
                && ["type", "source", "status", "created_at"]
                    .iter()
                    .all(|key| full[*key] == compact[*key])
                && full.get("truncated_fields").is_none()
                && fields.iter().all(|field| {
                    field
                        .as_str()
                        .and_then(|key| full.get(key))
                        .is_some_and(|value| !value.is_null())
                });
            return Ok(matches.then_some(self.line.as_slice()));
        }
    }
}
