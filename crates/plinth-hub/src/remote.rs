//! Read file headers over HTTP Range: GGUF in growing windows, safetensors by its length prefix.

use serde::Serialize;

use crate::registry::RepoApi;
use crate::error::{HubError, Result};
use crate::gguf::{parse_header_mode, GgufHeader, ParseMode, ParseOutcome};
use crate::safetensors::{self, StHeader, StOutcome};

/// First GGUF window and its doubling cap (ADR 0002).
pub const GGUF_FIRST_WINDOW: u64 = 1 << 20;
/// The cap is the same 256 MiB the local reader accepts for one metadata string (`plinth_engines::gguf`): a GGUF whose
/// vocabulary is one large string is unusual but legal, and a smaller cap here would hide a model the engine could load.
pub const GGUF_WINDOW_CAP: u64 = 256 << 20;
/// First window of a quick (metadata-only) read: the keys it needs sit in the first few KB of the file.
pub const GGUF_META_WINDOW: u64 = 32 << 10;
/// First safetensors window; the exact header length is known after it, so at most one more read follows.
pub const ST_FIRST_WINDOW: u64 = 64 << 10;
/// One value with [`safetensors::MAX_HEADER_JSON`] (256 MiB): a header can never be larger than the cap it is read against.
pub const ST_WINDOW_CAP: u64 = 256 << 20;

#[derive(Debug, Clone, Serialize)]
pub struct GgufRead {
    #[serde(skip)]
    pub header: GgufHeader,
    /// Window sizes asked for, in order (1 MiB, 2 MiB, ...).
    pub windows: Vec<u64>,
    /// Bytes of the file actually received.
    pub bytes_received: u64,
    pub file_size: Option<u64>,
    pub endpoint: String,
}

/// Read the GGUF header of `path`. Only the file's first bytes are fetched: 1 MiB, then, if the metadata
/// (the tokenizer tables are the usual reason) does not fit, the window doubles up to 256 MiB. Bytes already
/// received are kept, so each growth step only requests the new part.
pub async fn read_gguf_header(client: &std::sync::Arc<dyn RepoApi>, repo: &str, rev: &str, path: &str, file_size: Option<u64>) -> Result<GgufRead> {
    read_gguf_header_from(client, repo, rev, path, file_size, GGUF_FIRST_WINDOW).await
}

/// Same, with another first window. Later shards of a split model hold only a tensor table (a few KB), so
/// they start with a small window.
pub async fn read_gguf_header_from(
    client: &std::sync::Arc<dyn RepoApi>,
    repo: &str,
    rev: &str,
    path: &str,
    file_size: Option<u64>,
    first_window: u64,
) -> Result<GgufRead> {
    read_gguf_header_with(client, repo, rev, path, file_size, first_window, ParseMode::Full).await
}

/// Quick read: stops at the first tokenizer table once the shape keys are parsed ([ParseMode::Meta]), so a
/// typical model costs one or two small requests instead of the 6 to 16 MiB of its tokenizer. The result has
/// no tensor infos (header.partial).
pub async fn read_gguf_meta(client: &std::sync::Arc<dyn RepoApi>, repo: &str, rev: &str, path: &str, file_size: Option<u64>) -> Result<GgufRead> {
    read_gguf_header_with(client, repo, rev, path, file_size, GGUF_META_WINDOW, ParseMode::Meta).await
}

/// Quick read that reads through the tokenizer tables to find the shape keys ([ParseMode::MetaThrough]); the fallback
/// for a file whose architecture keys come after its tokenizer.
pub async fn read_gguf_meta_through(client: &std::sync::Arc<dyn RepoApi>, repo: &str, rev: &str, path: &str, file_size: Option<u64>) -> Result<GgufRead> {
    read_gguf_header_with(client, repo, rev, path, file_size, GGUF_META_WINDOW, ParseMode::MetaThrough).await
}

pub async fn read_gguf_header_with(
    client: &std::sync::Arc<dyn RepoApi>,
    repo: &str,
    rev: &str,
    path: &str,
    file_size: Option<u64>,
    first_window: u64,
    mode: ParseMode,
) -> Result<GgufRead> {
    let mut buf: Vec<u8> = Vec::new();
    let mut windows = Vec::new();
    let mut window = first_window.max(4096);
    let mut file_size = file_size;
    let mut endpoint = String::new();
    loop {
        if let Some(fs) = file_size {
            window = window.min(fs);
        }
        windows.push(window);
        let have = buf.len() as u64;
        if window > have {
            let r = client.read_range(repo, rev, path, have, window - have).await?;
            endpoint = r.endpoint;
            if r.total_size.is_some() {
                file_size = r.total_size;
            }
            let short = (r.bytes.len() as u64) < window - have;
            buf.extend_from_slice(&r.bytes);
            if short && file_size.is_none() {
                file_size = Some(buf.len() as u64);
            }
        }
        match parse_header_mode(&buf, file_size, mode)? {
            ParseOutcome::Done(header) => {
                return Ok(GgufRead { header, windows, bytes_received: buf.len() as u64, file_size, endpoint });
            }
            ParseOutcome::NeedMore(n) => {
                if let Some(fs) = file_size {
                    if buf.len() as u64 >= fs {
                        return Err(HubError::Gguf(format!("file ends after {fs} bytes inside the header ({path})")));
                    }
                }
                if window >= GGUF_WINDOW_CAP {
                    return Err(HubError::GgufTooLarge { cap: GGUF_WINDOW_CAP, needed: n });
                }
                // doubling, but never less than what the parser already knows it needs
                window = (window * 2).max(n.min(GGUF_WINDOW_CAP)).min(GGUF_WINDOW_CAP);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct StRead {
    pub header: StHeader,
    pub bytes_received: u64,
}

/// Read the JSON header of one `.safetensors` file (8-byte length, then the JSON).
pub async fn read_safetensors_header(client: &std::sync::Arc<dyn RepoApi>, repo: &str, rev: &str, path: &str) -> Result<StRead> {
    let mut buf: Vec<u8> = Vec::new();
    let mut want = ST_FIRST_WINDOW;
    loop {
        let have = buf.len() as u64;
        if want > have {
            let r = client.read_range(repo, rev, path, have, want - have).await?;
            let short = (r.bytes.len() as u64) < want - have;
            buf.extend_from_slice(&r.bytes);
            match safetensors::parse_header(&buf)? {
                StOutcome::Done(header) => return Ok(StRead { header, bytes_received: buf.len() as u64 }),
                StOutcome::NeedMore(total) => {
                    if short {
                        return Err(HubError::Safetensors(format!("{path}: file ends inside the header")));
                    }
                    if total > ST_WINDOW_CAP {
                        return Err(HubError::Safetensors(format!("{path}: header of {total} bytes is over the {ST_WINDOW_CAP} byte cap")));
                    }
                    want = total;
                }
            }
        } else {
            return Err(HubError::Safetensors(format!("{path}: no progress reading the header")));
        }
    }
}
