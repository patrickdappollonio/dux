//! Video and audio files for the editor's player: which extensions count, and the
//! byte-range answer the browser's media element asks for while it plays and seeks.
//!
//! The list of kinds is `web/src/lib/mediaKinds.json`, the same file the browser
//! reads to choose its viewer, so the two cannot disagree about what is media.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};

/// How much of the file one read takes while a body streams; the memory a
/// response holds at a time, whatever the file's size.
const CHUNK_BYTES: u64 = 256 * 1024;

/// Extension (lower case, no dot) to content type, for every video and audio kind.
static MEDIA_TYPES: LazyLock<HashMap<String, String>> = LazyLock::new(|| {
    let kinds: HashMap<String, HashMap<String, String>> =
        serde_json::from_str(include_str!("../web/src/lib/mediaKinds.json"))
            .expect("mediaKinds.json is a map of kind to a map of extension to content type");
    kinds.into_values().flatten().collect()
});

/// The content type of a path the player opens, or `None` when it is not media.
pub(crate) fn media_type_for_path(path: &str) -> Option<&'static str> {
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .filter(|(stem, _)| !stem.is_empty())
        .map(|(_, ext)| ext.to_ascii_lowercase())?;
    MEDIA_TYPES.get(&ext).map(String::as_str)
}

/// What a `Range` request header asks of a file of `len` bytes.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RangeAsk {
    /// No usable range: the whole file. A header dux does not understand (another
    /// unit, several ranges, bad syntax) is ignored, as HTTP allows.
    Whole,
    /// Bytes `start..=end`, both inside the file.
    Part { start: u64, end: u64 },
    /// A range that starts at or past the end of the file.
    Unsatisfiable,
}

pub(crate) fn range_ask(header: Option<&str>, len: u64) -> RangeAsk {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return RangeAsk::Whole;
    };
    if spec.contains(',') {
        return RangeAsk::Whole;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return RangeAsk::Whole;
    };
    let (first, last) = (first.trim(), last.trim());
    if first.is_empty() {
        // A suffix: the last `n` bytes.
        let Ok(n) = last.parse::<u64>() else {
            return RangeAsk::Whole;
        };
        if n == 0 || len == 0 {
            return RangeAsk::Unsatisfiable;
        }
        return RangeAsk::Part {
            start: len.saturating_sub(n),
            end: len - 1,
        };
    }
    let Ok(start) = first.parse::<u64>() else {
        return RangeAsk::Whole;
    };
    let end = if last.is_empty() {
        None
    } else {
        match last.parse::<u64>() {
            Ok(end) if end >= start => Some(end),
            _ => return RangeAsk::Whole,
        }
    };
    if start >= len {
        return RangeAsk::Unsatisfiable;
    }
    RangeAsk::Part {
        start,
        end: end.map_or(len - 1, |end| end.min(len - 1)),
    }
}

/// The version of a file, which a browser compares between the range requests of
/// one playback to notice that the file changed underneath it.
struct Validators {
    /// Strong: it changes with the file's identity, length or modification time.
    etag: String,
    last_modified: Option<String>,
}

impl Validators {
    fn of(meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        let etag = format!(
            "\"{:x}-{:x}-{:x}-{:x}.{:x}\"",
            meta.dev(),
            meta.ino(),
            meta.len(),
            meta.mtime(),
            meta.mtime_nsec()
        );
        let last_modified = meta.modified().ok().map(|at| {
            chrono::DateTime::<chrono::Utc>::from(at)
                .format("%a, %d %b %Y %H:%M:%S GMT")
                .to_string()
        });
        Self {
            etag,
            last_modified,
        }
    }

    /// Whether an `If-Range` lets the range through: only when it names this
    /// version exactly, by its ETag or its date. A weak tag never does.
    fn admit_range(&self, if_range: Option<&str>) -> bool {
        let Some(given) = if_range.map(str::trim) else {
            return true;
        };
        if given.starts_with('"') {
            return given == self.etag;
        }
        !given.starts_with("W/") && self.last_modified.as_deref() == Some(given)
    }
}

/// Answer a media file already opened and checked: the part the `Range` header
/// asks for, read in chunks on blocking threads as the browser takes it. A range
/// whose `If-Range` names another version of the file gets the whole file.
pub(crate) fn media_response(
    file: std::fs::File,
    meta: &std::fs::Metadata,
    content_type: &'static str,
    range: Option<&str>,
    if_range: Option<&str>,
) -> Response {
    let len = meta.len();
    let validators = Validators::of(meta);
    let range = range.filter(|_| validators.admit_range(if_range));
    let (status, start, count, content_range) = match range_ask(range, len) {
        RangeAsk::Whole => (StatusCode::OK, 0, len, None),
        RangeAsk::Part { start, end } => (
            StatusCode::PARTIAL_CONTENT,
            start,
            end - start + 1,
            Some(format!("bytes {start}-{end}/{len}")),
        ),
        RangeAsk::Unsatisfiable => {
            return (
                StatusCode::RANGE_NOT_SATISFIABLE,
                [
                    (header::CONTENT_RANGE, format!("bytes */{len}")),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                ],
            )
                .into_response();
        }
    };
    let mut response = Response::new(file_body(file, start, count));
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(count));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(value) = content_range.and_then(|v| HeaderValue::from_str(&v).ok()) {
        headers.insert(header::CONTENT_RANGE, value);
    }
    if let Ok(value) = HeaderValue::from_str(&validators.etag) {
        headers.insert(header::ETAG, value);
    }
    if let Some(value) = validators
        .last_modified
        .and_then(|v| HeaderValue::from_str(&v).ok())
    {
        headers.insert(header::LAST_MODIFIED, value);
    }
    // The same headers as every other raw file: working-copy bytes are not cached,
    // and a direct navigation downloads rather than renders in dux's origin.
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static("sandbox"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    response
}

/// `count` bytes of `file` from `start`, one chunk per blocking read. A file that
/// shrinks underneath ends the body with an error rather than a short success.
fn file_body(file: std::fs::File, start: u64, count: u64) -> Body {
    let file = Arc::new(file);
    let stream = futures_util::stream::unfold(
        (file, start, count),
        |(file, offset, remaining)| async move {
            if remaining == 0 {
                return None;
            }
            let want = remaining.min(CHUNK_BYTES);
            let reader = Arc::clone(&file);
            let read = tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
                use std::os::unix::fs::FileExt;
                let mut buf = vec![0; usize::try_from(want).unwrap_or(usize::MAX)];
                let n = reader.read_at(&mut buf, offset)?;
                if n == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "the file became shorter while it was being sent",
                    ));
                }
                buf.truncate(n);
                Ok(buf)
            })
            .await
            .unwrap_or_else(|e| Err(std::io::Error::other(e)));
            match read {
                Ok(buf) => {
                    let n = u64::try_from(buf.len()).unwrap_or(remaining);
                    Some((Ok(Bytes::from(buf)), (file, offset + n, remaining - n)))
                }
                // An error ends the stream: the next poll sees nothing left.
                Err(e) => Some((Err(e), (file, offset, 0))),
            }
        },
    );
    Body::from_stream(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_the_player_promises_has_a_media_type() {
        for (path, want) in [
            ("clip.mp4", "video/mp4"),
            ("clip.M4V", "video/mp4"),
            ("clip.webm", "video/webm"),
            ("clip.mov", "video/quicktime"),
            ("clip.ogv", "video/ogg"),
            ("song.mp3", "audio/mpeg"),
            ("song.wav", "audio/wav"),
            ("song.ogg", "audio/ogg"),
            ("song.oga", "audio/ogg"),
            ("song.m4a", "audio/mp4"),
            ("song.aac", "audio/aac"),
            ("song.flac", "audio/flac"),
            ("song.opus", "audio/ogg"),
            ("song.weba", "audio/webm"),
        ] {
            assert_eq!(
                media_type_for_path(&format!("media/{path}")),
                Some(want),
                "{path}"
            );
        }
    }

    #[test]
    fn other_files_are_not_media() {
        for path in ["logo.png", "notes.txt", "Makefile", "v1.mp4/README", ".mp4"] {
            assert_eq!(media_type_for_path(path), None, "{path}");
        }
    }

    #[test]
    fn a_range_header_is_read_against_the_file_length() {
        let len = 100;
        assert_eq!(range_ask(None, len), RangeAsk::Whole);
        assert_eq!(
            range_ask(Some("bytes=10-19"), len),
            RangeAsk::Part { start: 10, end: 19 }
        );
        assert_eq!(
            range_ask(Some("bytes=90-"), len),
            RangeAsk::Part { start: 90, end: 99 }
        );
        assert_eq!(
            range_ask(Some("bytes=90-500"), len),
            RangeAsk::Part { start: 90, end: 99 }
        );
        assert_eq!(
            range_ask(Some("bytes=-10"), len),
            RangeAsk::Part { start: 90, end: 99 }
        );
        assert_eq!(
            range_ask(Some("bytes=-500"), len),
            RangeAsk::Part { start: 0, end: 99 }
        );
        assert_eq!(range_ask(Some("bytes=100-"), len), RangeAsk::Unsatisfiable);
        assert_eq!(range_ask(Some("bytes=-0"), len), RangeAsk::Unsatisfiable);
        assert_eq!(range_ask(Some("bytes=0-"), 0), RangeAsk::Unsatisfiable);
    }

    #[test]
    fn a_range_dux_does_not_understand_asks_for_the_whole_file() {
        for header in [
            "items=0-5",
            "bytes=0-5,10-15",
            "bytes=20-10",
            "bytes=a-b",
            "bytes=",
            "bytes=5",
        ] {
            assert_eq!(range_ask(Some(header), 100), RangeAsk::Whole, "{header}");
        }
    }
}
