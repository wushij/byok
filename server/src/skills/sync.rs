//! Skills SSOT 文件系统管理：目录名安全校验、SKILL.md 解析、内容哈希、跨平台 symlink/junction 同步与复制。

use std::{
    collections::BTreeMap,
    fs,
    path::{Component, Path, PathBuf},
};

use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// Skills 单一事实来源（SSOT）目录：`~/.byok/skills`。
pub fn ssot_skills_dir() -> Result<PathBuf> {
    let dir = crate::config::managed_data_dir()?.join("skills");
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// 校验并规范化单段安装目录名，防止路径穿越。
pub fn sanitize_install_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains('\\') {
        return None;
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(name)), None) => {
            let s = name.to_string_lossy().trim().to_owned();
            if s.is_empty() || s == "." || s == ".." || s.starts_with('.') {
                None
            } else {
                Some(s)
            }
        }
        _ => None,
    }
}

/// 严格校验数据库或外部来源给出的目录名（要求与归一化结果逐字相等，且禁止保留路由名 `ignored`）。
pub fn require_valid_directory(directory: &str) -> Result<String> {
    match sanitize_install_name(directory) {
        Some(n) if n == directory && n != "ignored" => Ok(n),
        _ => Err(Error::Config(format!(
            "非法的 Skill 目录名（可能存在路径穿越或使用了保留名 ignored）：{directory:?}"
        ))),
    }
}

/// 判定路径是否为符号链接或 Windows NTFS 目录联接（Junction / Reparse Point）。
pub fn is_symlink(path: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// 跨平台把 `src`（SSOT 中的 Skill 目录）同步链接到 `dest`（目标工具 skills/<dir>）。
/// Windows 无开发者模式/管理员权限时报 1314 时自动回退为安全加引号的 `mklink /J` 目录联接；
/// 若仍失败则回退到递归复制，保证功能可用。
pub fn sync_skill_dir(src: &Path, dest: &Path) -> Result<()> {
    if !src.is_dir() {
        return Err(Error::Config(format!(
            "Skill 源目录不存在：{}",
            src.display()
        )));
    }
    if paths_alias(src, dest) {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut backup: Option<PathBuf> = None;
    if dest.exists() || is_symlink(dest) {
        // 已是指向同一源的链接则直接复用；其余情况（含既有符号链接/联接）先移至同级临时备份，安装失败自动回滚。
        if is_symlink(dest) {
            if let Ok(target) = fs::read_link(dest) {
                if paths_alias(src, &target) {
                    return Ok(());
                }
            }
        }
        let parent = dest.parent().unwrap_or_else(|| Path::new("."));
        let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("skill");
        let backup_path = parent.join(format!(".{name}.bak-{}", uuid::Uuid::new_v4()));
        fs::rename(dest, &backup_path)?;
        backup = Some(backup_path);
    }
    let install_result = match create_symlink(src, dest) {
        Ok(()) => Ok(()),
        Err(sym_err) => {
            tracing::warn!(%sym_err, src = %src.display(), dest = %dest.display(), "Skill 符号链接与目录联接失败，回退为复制模式");
            let _ = remove_skill_entry(dest, src);
            copy_dir_recursive(src, dest)
        }
    };
    match (install_result, backup) {
        (Ok(()), Some(backup_path)) => {
            let _ = remove_skill_entry(&backup_path, src);
            Ok(())
        }
        (Ok(()), None) => Ok(()),
        (Err(err), Some(backup_path)) => {
            let _ = remove_skill_entry(dest, src);
            if let Err(restore_err) = fs::rename(&backup_path, dest) {
                tracing::error!(%restore_err, backup = %backup_path.display(), "回滚旧 Skill 目录失败");
            }
            Err(err)
        }
        (Err(err), None) => Err(err),
    }
}

/// 移除目标工具目录下的 Skill 条目（若是 symlink/junction 仅移除链接，绝不删 SSOT 源目录）。
pub fn remove_skill_entry(dest: &Path, ssot_root: &Path) -> Result<()> {
    if paths_alias(dest, ssot_root) || dest == ssot_root {
        return Err(Error::Config("拒绝删除 SSOT 根目录".into()));
    }
    let meta = match fs::symlink_metadata(dest) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::Io(e)),
    };
    // 统一复用 is_symlink（覆盖 Windows NTFS Junction / Reparse Point），避免误走 remove_dir_all。
    if is_symlink(dest) {
        #[cfg(windows)]
        {
            // Windows 目录符号链接 / junction 走 remove_dir 仅删链接本身。
            if fs::remove_dir(dest).is_err() {
                fs::remove_file(dest)?;
            }
        }
        #[cfg(not(windows))]
        {
            fs::remove_file(dest)?;
        }
        return Ok(());
    }
    if meta.is_dir() {
        // 父级目录（如工具 skills 根）本身是符号链接/联接时，拒绝递归删除实体子目录以免误删共享目录文件。
        if let Some(parent) = dest.parent() {
            if is_symlink(parent) {
                return Err(Error::Config(format!(
                    "目标父目录为符号链接或目录联接，拒绝递归删除实体目录：{}",
                    dest.display()
                )));
            }
        }
        // 避免实体目标与 SSOT 重叠造成误删（双向包含判定）。
        if let (Ok(canon_dest), Ok(canon_ssot)) = (dest.canonicalize(), ssot_root.canonicalize()) {
            if canon_dest == canon_ssot
                || canon_ssot.starts_with(&canon_dest)
                || canon_dest.starts_with(&canon_ssot)
            {
                return Err(Error::Config("拒绝删除与 SSOT 重叠的目录".into()));
            }
        }
        fs::remove_dir_all(dest)?;
    } else {
        fs::remove_file(dest)?;
    }
    Ok(())
}

fn create_symlink(src: &Path, dest: &Path) -> Result<()> {
    #[cfg(unix)]
    let result = std::os::unix::fs::symlink(src, dest);
    #[cfg(windows)]
    let result = match std::os::windows::fs::symlink_dir(src, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() != Some(1314) => Err(err),
        Err(err) => create_junction(src, dest).map_err(|j_err| {
            tracing::warn!(%j_err, "目录联接创建失败");
            err
        }),
    };
    result.map_err(|e| {
        Error::Config(format!(
            "创建 Skill 链接失败：{} -> {} ({e})",
            src.display(),
            dest.display()
        ))
    })
}

/// Windows 目录联接（`mklink /J`），防御 cmd 元字符与环境变量展开注入。
#[cfg(windows)]
fn create_junction(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn quoted(path: &Path) -> std::io::Result<String> {
        match path.to_str() {
            Some(text) if !text.contains(['"', '%']) && !text.chars().any(char::is_control) => {
                Ok(format!("\"{text}\""))
            }
            _ => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("路径包含不允许的字符，无法创建目录联接：{}", path.display()),
            )),
        }
    }

    let link = std::path::absolute(dest)?;
    let target = std::path::absolute(src)?;
    let output = std::process::Command::new("cmd")
        .raw_arg(format!(
            "/D /V:OFF /C mklink /J {} {}",
            quoted(&link)?,
            quoted(&target)?
        ))
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "mklink /J 失败（{}）：{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

pub fn paths_alias(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    matches!(
        (left.canonicalize(), right.canonicalize()),
        (Ok(l), Ok(r)) if l == r
    )
}

/// 判断 Skill 目录内是否属于应忽略的临时/备份/版本控制文件。
/// 忽略 `.git`、系统元数据以及 `*.bak`、`*.bak-*`、`*.bak.*`、`*.tmp`、`*.swp`、`*.swo`、`*~`，
/// 避免各工具留下的历史备份文件触发整目录哈希冲突误报。
pub fn is_ignored_skill_file(name: &str) -> bool {
    if matches!(name, ".git" | ".DS_Store" | "Thumbs.db") {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".bak")
        || lower.contains(".bak-")
        || lower.contains(".bak.")
        || lower.ends_with(".tmp")
        || lower.ends_with(".swp")
        || lower.ends_with(".swo")
        || lower.ends_with('~')
}

/// 递归复制目录（跳过 `.git`、临时备份文件与符号链接以防死循环和垃圾扩散）。
pub fn copy_dir_recursive(src: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if is_ignored_skill_file(&name.to_string_lossy()) {
            continue;
        }
        let meta = entry.file_type()?;
        if meta.is_symlink() {
            continue;
        }
        let from = entry.path();
        let to = dest.join(&name);
        if meta.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if meta.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// 原子替换目标 Skill 目录（先写到同级临时目录再交换，避免失败损坏旧版本）。
/// 若源与目标指向同一实体路径则直接返回，避免自我重命名造成数据丢失。
pub fn replace_dir_safely(src: &Path, dest: &Path) -> Result<()> {
    if paths_alias(src, dest) {
        return Ok(());
    }
    if is_symlink(dest) {
        return Err(Error::Config(format!(
            "目标路径是符号链接或目录联接，拒绝整目录替换：{}",
            dest.display()
        )));
    }
    let parent = dest
        .parent()
        .ok_or_else(|| Error::Config("无效的目标目录".into()))?;
    fs::create_dir_all(parent)?;
    // 防止源目录是目标目录或其父目录的祖先（如传入 SSOT 根目录）引发无限递归复制。
    if let (Ok(canon_src), Ok(canon_parent)) = (src.canonicalize(), parent.canonicalize()) {
        if canon_parent.starts_with(&canon_src) {
            return Err(Error::Config(format!(
                "源目录不能包含目标目录（{} 包含 {}）",
                src.display(),
                dest.display()
            )));
        }
    }
    let stage = parent.join(format!(".tmp-{}", uuid::Uuid::new_v4().simple()));
    let backup = parent.join(format!(".bak-{}", uuid::Uuid::new_v4().simple()));
    copy_dir_recursive(src, &stage)?;
    let had_old = dest.exists();
    if had_old {
        fs::rename(dest, &backup)?;
    }
    if let Err(err) = fs::rename(&stage, dest) {
        if had_old {
            let _ = fs::rename(&backup, dest);
        }
        let _ = fs::remove_dir_all(&stage);
        return Err(Error::Io(err));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

/// 计算 Skill 目录内容的确定性 SHA-256 哈希（忽略 `.git`、系统杂项与 `*.bak*` 备份文件）。
pub fn compute_dir_hash(dir: &Path) -> Result<String> {
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    collect_hash_files(dir, dir, &mut files)?;
    let mut hasher = Sha256::new();
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        let bytes = fs::read(&path)?;
        hasher.update(bytes);
        hasher.update([0xffu8]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// 比较两个 Skill 目录（忽略 `.git`、系统杂项与 `*.bak*` 备份文件），返回存在实质差异的相对路径清单。
pub fn diff_skill_dirs(left: &Path, right: &Path) -> Result<Vec<String>> {
    let mut left_files = BTreeMap::new();
    let mut right_files = BTreeMap::new();
    if left.is_dir() {
        collect_hash_files(left, left, &mut left_files)?;
    }
    if right.is_dir() {
        collect_hash_files(right, right, &mut right_files)?;
    }
    let mut all_keys = std::collections::BTreeSet::new();
    all_keys.extend(left_files.keys().cloned());
    all_keys.extend(right_files.keys().cloned());

    let mut diffs = Vec::new();
    for key in all_keys {
        match (left_files.get(&key), right_files.get(&key)) {
            (Some(l), Some(r)) => {
                if !files_equal_streaming(l, r)? {
                    diffs.push(key);
                }
            }
            _ => diffs.push(key),
        }
    }
    Ok(diffs)
}

/// 分块流式比较两个文件内容是否一致，先比文件大小再读字节，避免大文件撑爆内存。
fn files_equal_streaming(left: &Path, right: &Path) -> Result<bool> {
    use std::io::Read;
    let l_len = fs::metadata(left)?.len();
    let r_len = fs::metadata(right)?.len();
    if l_len != r_len {
        return Ok(false);
    }
    let mut lf = fs::File::open(left)?;
    let mut rf = fs::File::open(right)?;
    let mut lbuf = [0u8; 64 * 1024];
    let mut rbuf = [0u8; 64 * 1024];
    loop {
        let ln = lf.read(&mut lbuf)?;
        let rn = rf.read(&mut rbuf)?;
        if ln != rn {
            return Ok(false);
        }
        if ln == 0 {
            return Ok(true);
        }
        if lbuf[..ln] != rbuf[..rn] {
            return Ok(false);
        }
    }
}

fn collect_hash_files(root: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if is_ignored_skill_file(&name_str) {
            continue;
        }
        let meta = entry.file_type()?;
        if meta.is_symlink() {
            continue;
        }
        let path = entry.path();
        if meta.is_dir() {
            collect_hash_files(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.insert(rel, path);
        }
    }
    Ok(())
}

/// 从 Skill 目录的 `SKILL.md` YAML frontmatter 解析名称与简介。
pub fn parse_skill_metadata(dir: &Path, fallback_name: &str) -> (String, Option<String>) {
    let skill_md = dir.join("SKILL.md");
    let Ok(text) = fs::read_to_string(&skill_md) else {
        return (fallback_name.to_owned(), None);
    };
    let (name, description) = parse_frontmatter(&text);
    (
        name.filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_name.to_owned()),
        description.filter(|s| !s.is_empty()),
    )
}

pub fn parse_frontmatter(markdown: &str) -> (Option<String>, Option<String>) {
    let normalized = markdown.trim_start_matches('\u{feff}');
    let Some(rest) = normalized
        .strip_prefix("---\r\n")
        .or_else(|| normalized.strip_prefix("---\n"))
    else {
        return (None, None);
    };
    let Some(end_idx) = rest.find("\n---") else {
        return (None, None);
    };
    let header = &rest[..end_idx];
    let mut name = None;
    let mut description = None;
    let mut lines = header.lines().peekable();
    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let raw_val = v.trim();
        let val = if matches!(raw_val, "|" | ">" | "|-" | ">-") {
            let mut block = Vec::new();
            while let Some(next) = lines.peek() {
                if next.starts_with(' ') || next.starts_with('\t') {
                    block.push(lines.next().unwrap().trim());
                } else {
                    break;
                }
            }
            block.join(" ")
        } else {
            unquote(raw_val)
        };
        match key {
            "name" if name.is_none() => name = Some(val),
            "description" if description.is_none() => description = Some(val),
            _ => {}
        }
    }
    (name, description)
}

fn unquote(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].trim().to_owned()
    } else {
        t.to_owned()
    }
}
