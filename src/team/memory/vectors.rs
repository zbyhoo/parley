//! Local static word embeddings. Keep vocabulary lookups on disk and read
//! just the rows used by the query. No Python, daemon or network at inference.
use super::{Db, Result};
use crate::team::session;
use anyhow::{Context, ensure};
use serde_json::Value;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::process::Command;

const URL: &str = "https://huggingface.co/minishlab/potion-multilingual-128M/resolve/main";
const MODEL: &str = "potion-38ebd7f";
pub(super) struct Model {
    db: Db,
    file: File,
    offset: u64,
    dim: usize,
}

fn layout(mut file: &File) -> Result<(u64, usize, usize)> {
    let mut prefix = [0; 8];
    file.read_exact(&mut prefix)?;
    let len = u64::from_le_bytes(prefix);
    ensure!((1..=1048576).contains(&len), "invalid safetensors header");
    let mut buf = vec![0; len as usize];
    file.read_exact(&mut buf)?;
    let header: Value = serde_json::from_slice(&buf)?;
    let tensor = header
        .as_object()
        .context("missing model")?
        .values()
        .find(|t| t["dtype"] == "F32" && t["shape"].as_array().is_some_and(|s| s.len() == 2))
        .context("missing F32 embeddings")?;
    let n = tensor["shape"][0].as_u64().unwrap_or(0);
    let d = tensor["shape"][1].as_u64().unwrap_or(0);
    let start = tensor["data_offsets"][0].as_u64().context("offset")?;
    let size = file.metadata()?.len();
    ensure!(
        (1..=2_000_000).contains(&n)
            && (1..=2048).contains(&d)
            && start <= size
            && size - 8 - len >= start
            && size - 8 - len - start >= n * d * 4,
        "bad embedding matrix"
    );
    Ok((8 + len + start, d as usize, n as usize))
}

fn build(dir: &Path) -> Result<()> {
    let (_, _, n) = layout(&File::open(dir.join("model.safetensors"))?)?;
    let tokenizer: Value = serde_json::from_reader(std::io::BufReader::new(File::open(
        dir.join("tokenizer.json"),
    )?))?;
    let vocab = &tokenizer["model"]["vocab"];
    let mut rows = vec![];
    if let Some(map) = vocab.as_object() {
        for (s, id) in map {
            rows.push((s.as_str(), id.as_u64().context("token id")? as usize));
        }
    } else {
        for (idx, item) in vocab
            .as_array()
            .context("missing vocabulary")?
            .iter()
            .enumerate()
        {
            rows.push((item[0].as_str().context("token")?, idx));
        }
    }
    ensure!(
        !rows.is_empty() && rows.iter().all(|(_, i)| *i < n),
        "model and tokenizer mismatch"
    );
    let db = Db::open_v1(&dir.join("words.db"), 1000, true)?;
    db.init_v1(|| {
        db.run(
            "CREATE TABLE words(word TEXT PRIMARY KEY, idx INTEGER NOT NULL) WITHOUT ROWID",
            &[],
        )?;
        for (word, id) in rows {
            db.run(
                "INSERT OR IGNORE INTO words VALUES(?,?)",
                &[word, &id.to_string()],
            )?;
        }
        Ok(())
    })
}

const RETRY_SECS: u64 = 900;
fn recent_failure(home: &Path) -> bool {
    home.join("download.failed")
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|stamp| stamp.elapsed().ok())
        .is_some_and(|age| age.as_secs() < RETRY_SECS)
}
fn download_lock(home: &Path) -> Result<File> {
    Ok(std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join("download.lock"))?)
}

pub(super) fn status() -> Result<&'static str> {
    let home = session::private_dir("models")?;
    if home.join(MODEL).is_dir() {
        return Ok("ready");
    }
    if download_lock(&home)?.try_lock().is_err() {
        return Ok("downloading");
    }
    if recent_failure(&home) {
        return Ok("retry_later");
    }
    Ok("pending")
}

pub(super) fn install(auto: bool) -> Result<()> {
    let home = session::private_dir("models")?;
    let dest = home.join(MODEL);
    if dest.exists() {
        return Ok(());
    }
    // One download for all concurrent projects. Only background indexers
    // (or a manual memory index) can wait on this lock.
    let lock = download_lock(&home)?;
    lock.lock()?;
    if dest.exists() {
        return Ok(());
    }
    ensure!(
        !auto || !recent_failure(&home),
        "Model niedostępny, ponowię próbę później"
    );
    let result = download(&home, &dest);
    let marker = home.join("download.failed");
    if result.is_err() {
        let _ = File::create(marker);
    } else {
        let _ = std::fs::remove_file(marker);
    }
    result
}

fn download(home: &Path, dest: &Path) -> Result<()> {
    let tmp = tempfile::tempdir_in(home)?;
    for (file, expected) in [
        (
            "tokenizer.json",
            "19f1909063da3cfe3bd83a782381f040dccea475f4816de11116444a73e1b6a1",
        ),
        (
            "model.safetensors",
            "14b5eb39cb4ce5666da8ad1f3dc6be4346e9b2d601c073302fa0a31bf7943397",
        ),
    ] {
        let status = Command::new("curl")
            .args(["-q", "-fL", "--proto", "=https", "--max-time", "900", "-o"])
            .arg(tmp.path().join(file))
            .arg(format!("{URL}/{file}"))
            .status()?;
        ensure!(
            status.success(),
            "Pobieranie przerwane. Wyszukiwanie tekstowe nadal działa."
        );
        let mut sum = if cfg!(target_os = "macos") {
            let mut c = Command::new("shasum");
            c.args(["-a", "256"]);
            c
        } else {
            Command::new("sha256sum")
        };
        let output = sum.arg(tmp.path().join(file)).output()?;
        ensure!(
            output.status.success()
                && String::from_utf8_lossy(&output.stdout)
                    .split_whitespace()
                    .next()
                    == Some(expected),
            "Niewłaściwa suma pliku {file}"
        );
    }
    build(tmp.path())?;
    std::fs::rename(tmp.path(), dest)?;
    Ok(())
}

pub(super) enum Access {
    Search,
    Index,
}

impl Model {
    fn at(path: &Path, access: Access) -> Result<Self> {
        let file = File::open(path.join("model.safetensors"))?;
        let (offset, dim, _) = layout(&file)?;
        let path = path.join("words.db");
        let db = match access {
            Access::Search => {
                let db = Db::read_only(&path, 5)?;
                db.version_v1()?;
                db
            }
            Access::Index => {
                let db = Db::open_v1(&path, 1000, false)?;
                db.init_v1(|| db.run("SELECT word,idx FROM words LIMIT 0", &[]))?;
                db
            }
        };
        Ok(Self {
            db,
            file,
            offset,
            dim,
        })
    }
    pub fn open(access: Access) -> Result<Self> {
        Self::at(&session::private_dir("models")?.join(MODEL), access)
    }

    // Static embeddings need no attention pass. Approximate the original
    // tokenizer with longest-prefix pieces for SentencePiece and WordPiece.
    pub fn encode(&self, text: &str) -> Result<Vec<f32>> {
        let mut v = vec![0.; self.dim];
        let mut row = vec![0; self.dim * 4];
        let mut remaining = 256;
        for word in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .take(128)
        {
            let word = word.chars().take(48).collect::<String>().to_lowercase();
            let mut s = &word[..];
            while !s.is_empty() && remaining > 0 {
                remaining -= 1;
                let prefix = if s.len() == word.len() { "▁" } else { "" };
                let mut piece = s;
                while !piece.is_empty() {
                    let token = format!("{prefix}{piece}");
                    const FIND: &str = "SELECT idx FROM words WHERE word IN (?1,?2,?3)
                        ORDER BY word=?1 DESC LIMIT 1";
                    let found = self
                        .db
                        .rows(FIND, &[&token, piece, &format!("##{piece}")])?;
                    if let Some(i) = found.first() {
                        let id = i.parse::<u64>()?;
                        ensure!(id < 2_000_000, "token out of bounds");
                        self.file
                            .read_exact_at(&mut row, self.offset + id * (self.dim as u64 * 4))?;
                        for (x, b) in v.iter_mut().zip(row.as_chunks::<4>().0) {
                            *x += f32::from_le_bytes(*b);
                        }
                        break;
                    }
                    piece = &piece[..piece.char_indices().next_back().unwrap().0];
                }
                if piece.is_empty() {
                    break;
                }
                s = &s[piece.len()..];
            }
        }
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0. {
            for x in &mut v {
                *x /= norm
            }
        }
        Ok(v)
    }
}

// One printable byte per dimension, scaled per vector.
pub(super) fn pack(v: &[f32]) -> String {
    let max = v.iter().fold(0f32, |a, b| a.max(b.abs())).max(f32::EPSILON);
    v.iter()
        .map(|x| char::from((79 + (46. * x / max).round() as i16) as u8))
        .collect()
}
pub(super) fn cosine(q: &[f32], s: &str) -> f32 {
    let (mut dot, mut norm) = (0., 0.);
    for (x, b) in q.iter().zip(s.bytes()) {
        let y = b as f32 - 79.;
        dot += x * y;
        norm += y * y;
    }
    dot / norm.max(1.).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn semantic_neighbours_without_common_tokens() {
        let d = tempfile::tempdir().unwrap();
        let h = r#"{"embeddings":{"dtype":"F32","shape":[3,2],"data_offsets":[0,24]}}"#;
        let mut data = (h.len() as u64).to_le_bytes().to_vec();
        data.extend_from_slice(h.as_bytes());
        for v in [1f32, 0., 0.9, 0.1, 0., 1.] {
            data.extend(v.to_le_bytes())
        }
        std::fs::write(d.path().join("model.safetensors"), data).unwrap();
        std::fs::write(
            d.path().join("tokenizer.json"),
            r#"{"model":{"vocab":[["▁błąd",0],["▁error",0],["▁rain",0]]}}"#,
        )
        .unwrap();
        build(d.path()).unwrap();
        let m = Model::at(d.path(), Access::Index).unwrap();
        let q = m.encode("BŁĄD").unwrap();
        assert!(cosine(&q, &pack(&m.encode("error").unwrap())) > 0.98);
        assert!(cosine(&q, &pack(&m.encode("rain").unwrap())) < 0.1);
        assert_eq!(m.db.rows("PRAGMA user_version", &[]).unwrap(), ["1"]);
        m.db.run("PRAGMA user_version=0", &[]).unwrap();
        drop(m);
        let search = Model::at(d.path(), Access::Search).unwrap();
        assert_eq!(search.encode("BŁĄD").unwrap(), q);
        assert_eq!(search.db.version_v1().unwrap(), 0);
        drop(search);
        let legacy = Model::at(d.path(), Access::Index).unwrap();
        assert_eq!(legacy.encode("BŁĄD").unwrap(), q);
        assert_eq!(legacy.db.rows("PRAGMA user_version", &[]).unwrap(), ["1"]);
        legacy.db.run("PRAGMA user_version=9", &[]).unwrap();
        drop(legacy);
        let path = d.path().join("words.db");
        let before = std::fs::read(&path).unwrap();
        assert!(Model::at(d.path(), Access::Index).is_err());
        assert!(Model::at(d.path(), Access::Search).is_err());
        assert_eq!(std::fs::read(path).unwrap(), before);
    }
}
