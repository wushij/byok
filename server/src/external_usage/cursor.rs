//! 增量文件读取与尾字节指纹校验（避免重复全量扫，同时识别文件被外部等长/更大重写）。

use std::{
    fs::File,
    io::{BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use crate::store::ExternalSyncCursor;

const TAIL_WINDOW_BYTES: u64 = 4096;
const MAX_INCREMENTAL_BYTES: u64 = 64 * 1024 * 1024;
/// zstd 帧魔数（little-endian）。
pub const ZSTD_MAGIC: [u8; 4] = 0xFD2F_B528_u32.to_le_bytes();
/// 单文件压缩读取上限（64 MiB）与解压总输出上限（128 MiB），防止压缩炸弹或异常日志引发 OOM。
const MAX_ZSTD_RAW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ZSTD_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;

/// 判断路径扩展名是否为 zstd 压缩文件（兼容 `.zst` 与 `.zstd`）。
pub fn is_zstd_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zst") || e.eq_ignore_ascii_case("zstd"))
}

/// 读取会话文本文件（支持纯文本 UTF-8 与多帧 `.zst`/`.zstd`），带压缩与解压双重体积上限保护。
pub fn read_session_text_checked(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_ZSTD_RAW_BYTES {
        tracing::warn!(
            path = %path.display(),
            size = meta.len(),
            "session file exceeds 64 MiB cap, skipping"
        );
        return None;
    }
    let file = File::open(path).ok()?;
    let mut raw = Vec::new();
    file.take(MAX_ZSTD_RAW_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_ZSTD_RAW_BYTES {
        tracing::warn!(path = %path.display(), "session file grew past 64 MiB cap during read, skipping");
        return None;
    }
    if !is_zstd_path(path) {
        return String::from_utf8(raw).ok();
    }
    decode_zstd_frames_checked(&raw)
}

/// 逐帧解压多帧 zstd 会话文件（带输出上限保护）：
/// - 遇解压炸弹超限或非末尾中间帧损坏时返回 `None`，避免调用方用 `replace_file = true` 误删已入库历史；
/// - 仅容忍真正的末尾半帧（文件仍在流式追加写入），尽量解出可读前缀。
pub fn decode_zstd_frames_checked(raw: &[u8]) -> Option<String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= raw.len() {
        let Some(rel) = find_zstd_magic(&raw[offset..]) else {
            break;
        };
        let frame_start = offset + rel;
        let remaining = &raw[frame_start..];
        match zstd::zstd_safe::find_frame_compressed_size(remaining) {
            Ok(frame_len) if frame_len > 0 && frame_len <= remaining.len() => {
                let slice = &remaining[..frame_len];
                let Ok(decoder) = zstd::stream::read::Decoder::new(slice) else {
                    tracing::warn!(
                        frame_start,
                        "zstd decoder init failed, keeping existing rows"
                    );
                    return None;
                };
                let budget = MAX_ZSTD_DECOMPRESSED_BYTES.saturating_sub(out.len());
                if budget == 0 {
                    tracing::warn!("zstd decompressed size exceeded 128 MiB cap, skipping file");
                    return None;
                }
                let mut frame_buf = Vec::new();
                if decoder
                    .take((budget + 1) as u64)
                    .read_to_end(&mut frame_buf)
                    .is_err()
                {
                    // 中间帧后面还有其他帧魔数说明是损坏而非末尾半帧：跳过本次替换以保护旧数据。
                    if find_zstd_magic(&remaining[frame_len..]).is_some() {
                        tracing::warn!(
                            frame_start,
                            "mid-file zstd frame corrupt, keeping existing rows"
                        );
                        return None;
                    }
                    break;
                }
                if frame_buf.len() > budget {
                    tracing::warn!("zstd decompressed size exceeded 128 MiB cap, skipping file");
                    return None;
                }
                out.extend_from_slice(&frame_buf);
                offset = frame_start + frame_len;
            }
            _ => {
                // 若后续字节中还存在另一 zstd 帧魔数，则属于中间损坏帧，不可覆盖删库。
                if find_zstd_magic(&remaining[4..]).is_some() {
                    tracing::warn!(
                        frame_start,
                        "mid-file zstd frame boundary corrupt, keeping existing rows"
                    );
                    return None;
                }
                // 真正的末尾半帧：带预算尽力解码已可读前缀。
                let budget = MAX_ZSTD_DECOMPRESSED_BYTES.saturating_sub(out.len());
                if budget == 0 {
                    return None;
                }
                if let Ok(decoder) = zstd::stream::read::Decoder::new(remaining) {
                    let mut frame_buf = Vec::new();
                    let _ = decoder
                        .single_frame()
                        .take((budget + 1) as u64)
                        .read_to_end(&mut frame_buf);
                    if frame_buf.len() > budget {
                        tracing::warn!(
                            "tail zstd frame exceeded 128 MiB decompressed cap, skipping file"
                        );
                        return None;
                    }
                    out.extend_from_slice(&frame_buf);
                }
                break;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn find_zstd_magic(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == ZSTD_MAGIC)
}

pub struct IncrementalLines {
    pub lines: Vec<String>,
    pub full_reload: bool,
    pub modified_ms: i64,
    pub file_size: i64,
    pub start_line_offset: i64,
    pub end_line_offset: i64,
    pub end_byte_offset: i64,
    pub end_tail_fingerprint: i64,
}

/// FNV-1a 64 位指纹（存 SQLite 时按位转为 `i64`）。
pub fn fingerprint_bytes(bytes: &[u8]) -> i64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash as i64
}

fn read_tail_fingerprint(file: &mut File, end_offset: u64) -> std::io::Result<i64> {
    if end_offset == 0 {
        return Ok(fingerprint_bytes(&[]));
    }
    let start = end_offset.saturating_sub(TAIL_WINDOW_BYTES);
    let len = (end_offset - start) as usize;
    file.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf)?;
    Ok(fingerprint_bytes(&buf))
}

pub fn file_meta(path: &Path) -> std::io::Result<(i64, i64)> {
    let meta = std::fs::metadata(path)?;
    let size = meta.len() as i64;
    let modified_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    Ok((modified_ms, size))
}

/// 联合计算 SQLite 主库与伴生 `-wal` 文件的元数据及 64 位变更签名，
/// 避免 WAL 模式下新写入落在 `-wal` 时主库 `mtime/size` 未变化而漏扫。
/// 注意：严禁将 `-shm` 纳入签名——Windows 下即便以只读模式打开 WAL 库也会刷新 `-shm` 的 `mtime`，
/// 导致 `bundle_sig` 每轮漂移，进而引发所有 SQLite 历史库永动机式全量重扫。
pub fn db_bundle_meta(path: &Path) -> std::io::Result<(i64, i64, i64)> {
    let (db_mtime, db_size) = file_meta(path)?;
    let mut wal_path = path.as_os_str().to_os_string();
    wal_path.push("-wal");
    let (wal_mtime, wal_size) = file_meta(Path::new(&wal_path)).unwrap_or((0, 0));

    let raw = format!("{db_mtime}:{db_size}|{wal_mtime}:{wal_size}");
    let sig = fingerprint_bytes(raw.as_bytes());
    Ok((
        db_mtime.max(wal_mtime),
        db_size.saturating_add(wal_size),
        sig,
    ))
}

/// 读取 JSONL 文件的新增完整行；若文件大小缩小或游标边界尾字节指纹不一致，则自动回退全量读取。
pub fn read_jsonl_incremental(
    path: &Path,
    previous: Option<&ExternalSyncCursor>,
) -> std::io::Result<Option<IncrementalLines>> {
    let (modified_ms, file_size) = file_meta(path)?;
    if let Some(prev) = previous {
        if prev.last_file_size == file_size && prev.last_modified_ms == modified_ms {
            return Ok(None);
        }
    }
    let mut file = File::open(path)?;
    let mut full_reload = true;
    let mut start_offset: u64 = 0;
    let mut start_line: i64 = 0;

    if let Some(prev) = previous {
        if let (Some(prev_byte), Some(prev_fp)) =
            (prev.last_byte_offset, prev.last_tail_fingerprint)
        {
            if prev_byte >= 0 && file_size >= prev_byte {
                if let Ok(actual_fp) = read_tail_fingerprint(&mut file, prev_byte as u64) {
                    if actual_fp == prev_fp {
                        full_reload = false;
                        start_offset = prev_byte as u64;
                        start_line = prev.last_line_offset;
                    }
                }
            }
        }
    }

    file.seek(SeekFrom::Start(start_offset))?;
    let mut reader = BufReader::new(&mut file);
    let mut lines = Vec::new();
    let mut current_offset = start_offset;
    let mut line_no = start_line;
    let mut bytes_read: u64 = 0;
    let mut capped = false;
    let mut buf = Vec::new();
    const MAX_SINGLE_LINE_BYTES: u64 = 16 * 1024 * 1024;
    use std::io::Read;
    loop {
        if bytes_read >= MAX_INCREMENTAL_BYTES {
            capped = true;
            break;
        }
        buf.clear();
        // 限制单行读取上限，防止畸形超长单行或无换行超大文件引发 OOM。
        let n = (&mut reader)
            .take(MAX_SINGLE_LINE_BYTES + 1)
            .read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        if n as u64 > MAX_SINGLE_LINE_BYTES && !buf.ends_with(b"\n") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "session JSONL line exceeds 16 MiB limit",
            ));
        }
        // 未以换行结束的尾行留待下次追加完整后再消费，避免半行 JSON 解析失败丢数据。
        if !buf.ends_with(b"\n") {
            break;
        }
        current_offset += n as u64;
        bytes_read = bytes_read.saturating_add(n as u64);
        line_no += 1;
        // 保留空行与非法 UTF-8 行的占位项，保证下游 `start_line_offset + idx` 行号严格与物理文件对齐。
        match String::from_utf8(std::mem::take(&mut buf)) {
            Ok(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    lines.push(String::new());
                } else {
                    lines.push(trimmed.to_owned());
                }
            }
            Err(error) => {
                tracing::warn!(
                    path = %path.display(),
                    line_no,
                    %error,
                    "skipped non-UTF-8 line while reading session JSONL"
                );
                lines.push(String::new());
            }
        }
    }
    drop(reader);
    if let Ok((_, after_size)) = file_meta(path) {
        if after_size < 0 || current_offset > after_size as u64 {
            return Ok(None);
        }
    }
    let end_tail_fingerprint = read_tail_fingerprint(&mut file, current_offset)?;
    // 若单次触及 64 MiB 上限，将游标 `file_size` 记为已消费偏移，以便下轮凭指纹无缝续读。
    let recorded_size = if capped {
        current_offset as i64
    } else {
        file_size
    };
    Ok(Some(IncrementalLines {
        lines,
        full_reload,
        modified_ms,
        file_size: recorded_size,
        start_line_offset: start_line,
        end_line_offset: line_no,
        end_byte_offset: current_offset as i64,
        end_tail_fingerprint,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn incremental_read_holds_partial_line_and_detects_rewrite() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("session.jsonl");
        std::fs::write(&file_path, "{\"a\":1}\n{\"half\":").unwrap();

        let first = read_jsonl_incremental(&file_path, None).unwrap().unwrap();
        assert!(first.full_reload);
        assert_eq!(first.lines, vec!["{\"a\":1}"]);
        assert_eq!(first.end_line_offset, 1);

        let cursor = ExternalSyncCursor {
            file_path: file_path.to_string_lossy().into_owned(),
            source: "codex".into(),
            last_modified_ms: first.modified_ms,
            last_file_size: first.file_size,
            last_line_offset: first.end_line_offset,
            last_byte_offset: Some(first.end_byte_offset),
            last_tail_fingerprint: Some(first.end_tail_fingerprint),
            parser_state_json: None,
            last_synced_at_ms: 0,
        };

        // 补全半行并追加新行：应走增量路径，不重复读第一行
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&file_path)
            .unwrap();
        f.write_all(b"2}\n").unwrap();
        drop(f);

        let second = read_jsonl_incremental(&file_path, Some(&cursor))
            .unwrap()
            .unwrap();
        assert!(!second.full_reload);
        assert_eq!(second.lines, vec!["{\"half\":2}"]);

        // 外部重写为等长以上但内容不同的文件：尾指纹变化应触发全量重扫
        let cursor2 = ExternalSyncCursor {
            last_modified_ms: second.modified_ms,
            last_file_size: second.file_size,
            last_line_offset: second.end_line_offset,
            last_byte_offset: Some(second.end_byte_offset),
            last_tail_fingerprint: Some(second.end_tail_fingerprint),
            ..cursor
        };
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&file_path, "{\"x\":9}\n{\"new_row\":123456}\n").unwrap();

        let third = read_jsonl_incremental(&file_path, Some(&cursor2))
            .unwrap()
            .unwrap();
        assert!(third.full_reload);
        assert_eq!(third.lines, vec!["{\"x\":9}", "{\"new_row\":123456}"]);
    }

    #[test]
    fn db_bundle_meta_ignores_shm_and_tracks_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("sample.db");
        let wal_path = dir.path().join("sample.db-wal");
        let shm_path = dir.path().join("sample.db-shm");

        std::fs::write(&db_path, b"sqlite-main").unwrap();
        std::fs::write(&wal_path, b"wal-1").unwrap();
        std::fs::write(&shm_path, b"shm-1").unwrap();
        let (_, _, sig1) = db_bundle_meta(&db_path).unwrap();

        // 仅改动 -shm（模拟 Windows 只读打开 WAL 库刷新 mtime）不应使签名失效。
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&shm_path, b"shm-2-changed-size").unwrap();
        let (_, _, sig2) = db_bundle_meta(&db_path).unwrap();
        assert_eq!(sig1, sig2);

        // 真实数据追加到 -wal 时，签名必须立即变化以触发增量同步。
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&wal_path, b"wal-1-appended").unwrap();
        let (_, _, sig3) = db_bundle_meta(&db_path).unwrap();
        assert_ne!(sig2, sig3);
    }
}
