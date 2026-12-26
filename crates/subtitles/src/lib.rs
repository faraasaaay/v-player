use thiserror::Error;

/// Compile-time OpenSubtitles API key injected by CI via `option_env!`.
/// Local `cargo check` works without secrets.
pub const OPENSUBTITLES_API_KEY: Option<&str> = option_env!("OPENSUBTITLES_API_KEY");

#[derive(Debug, Error)]
pub enum SubtitleError {
    #[error("file is too small ({size} bytes) to compute OpenSubtitles hash")]
    FileTooSmall { size: u64 },
}

/// Computes the OpenSubtitles 64-bit movie hash from total file size and the
/// first and last 64 KiB blocks. Works for both local files and HTTP range URLs.
pub fn compute_opensubtitles_hash(
    file_size: u64,
    head: &[u8],
    tail: &[u8],
) -> Result<String, SubtitleError> {
    const CHUNK: usize = 64 * 1024;
    if file_size < CHUNK as u64 || head.len() < CHUNK || tail.len() < CHUNK {
        return Err(SubtitleError::FileTooSmall { size: file_size });
    }

    let mut hash = file_size;
    for chunk in head[..CHUNK].chunks_exact(8) {
        let word = u64::from_le_bytes(chunk.try_into().expect("8-byte chunk"));
        hash = hash.wrapping_add(word);
    }
    for chunk in tail[tail.len() - CHUNK..].chunks_exact(8) {
        let word = u64::from_le_bytes(chunk.try_into().expect("8-byte chunk"));
        hash = hash.wrapping_add(word);
    }

    Ok(format!("{hash:016x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_zero_blocks_equals_file_size() {
        let zeros = vec![0u8; 64 * 1024];
        let hash = compute_opensubtitles_hash(123_456, &zeros, &zeros).unwrap();
        assert_eq!(hash, "000000000001e240");
    }

    #[test]
    fn hash_rejects_short_input() {
        let small = vec![0u8; 1024];
        assert!(compute_opensubtitles_hash(1024, &small, &small).is_err());
    }
}
