//! 原子私密写盘与 JSON / TOML 文件读取辅助。

use std::{fs, io::Write, path::Path};

use serde_json::{json, Value};

use crate::{Error, Result};

/// 将内容原子写入目标文件（同目录临时文件 + flush + persist），避免中途崩溃留下半截配置。
pub fn atomic_write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::Config(format!("无效的目标文件路径：{}", path.display())))?;
    fs::create_dir_all(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o600));
    }
    temp.persist(path).map_err(|e| Error::Io(e.error))?;
    Ok(())
}

/// 读取 JSON 对象文件（不存在或仅含空白时返回默认空对象）。
/// 若文件含 JSONC 注释，读取时自动走 json5 容错解析；`has_comments` 返回 `true` 以便写入侧拒绝破坏用户注释。
pub fn read_json_object(path: &Path, label: &str) -> Result<(Value, bool)> {
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((json!({}), false)),
        Err(e) => return Err(Error::Io(e)),
    };
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok((json!({}), false));
    }
    match serde_json::from_str::<Value>(text) {
        Ok(val) => {
            if !val.is_object() {
                return Err(Error::Config(format!(
                    "{label} 配置文件根节点必须是 JSON 对象"
                )));
            }
            Ok((val, false))
        }
        Err(strict_err) => {
            let val: Value = json5::from_str(text)
                .map_err(|_| Error::Config(format!("解析 {label} 配置失败：{strict_err}")))?;
            if !val.is_object() {
                return Err(Error::Config(format!(
                    "{label} 配置文件根节点必须是 JSON 对象"
                )));
            }
            Ok((val, true))
        }
    }
}

pub fn write_json_object(path: &Path, value: &Value) -> Result<()> {
    let pretty = serde_json::to_string_pretty(value)?;
    atomic_write_private(path, format!("{pretty}\n").as_bytes())
}

/// 读取 TOML 文本为 `toml_edit::DocumentMut`（不存在时返回空文档）。
pub fn read_toml_doc(path: &Path, label: &str) -> Result<toml_edit::DocumentMut> {
    let raw = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(toml_edit::DocumentMut::new())
        }
        Err(e) => return Err(Error::Io(e)),
    };
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(toml_edit::DocumentMut::new());
    }
    text.parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Config(format!("解析 {label} TOML 配置失败：{e}")))
}

pub fn write_toml_doc(path: &Path, doc: &toml_edit::DocumentMut) -> Result<()> {
    atomic_write_private(path, doc.to_string().as_bytes())
}
