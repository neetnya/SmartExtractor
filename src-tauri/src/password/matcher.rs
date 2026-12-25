use crate::config::PasswordEntry;
use crate::engine::sevenzip::apply_no_window_tokio;
use crate::engine::unrar::decode_unrar_console;
use crate::inspect::comment::extract_password_hints;
use crate::scanner::magic::ArchiveFormat;
use chardetng::EncodingDetector;
use encoding_rs::{GBK, SHIFT_JIS, UTF_8};
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

const GENERIC_PARENT_DIRS: &[&str] = &[
    "downloads",
    "download",
    "下载",
    "desktop",
    "桌面",
    "documents",
    "document",
    "文档",
    "temp",
    "tmp",
    "new folder",
    "新建文件夹",
    "users",
    "public",
    "videos",
    "pictures",
    "music",
    "games",
    "游戏",
    "网盘",
    "baidunetdiskdownload",
    "quarkclouddrive",
    "pikpak",
];

#[derive(Debug, Clone)]
pub struct PasswordCandidate {
    pub value: String,
    pub source_label: String,
    pub from_book: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyResult {
    Matched,
    WrongPassword,
    ArchiveBroken(String),
}

#[derive(Debug, Clone)]
pub enum ChainOutcome {
    Matched {
        password: String,
        source_label: String,
        from_book: bool,
    },
    NotFound {
        tried_count: usize,
    },
    ArchiveBroken(String),
}

/// 按规范优先级构造去重后的分层试密候选链：
/// 1. 注释正则提取出的候选词
/// 2. 直接父文件夹名（跳过 Downloads / 下载 / Desktop 等泛用名）
/// 3. 压缩包原文件名本身（去后缀主干 + 去分卷号主干 + 原文件名）
/// 4. 同目录旁车 .txt（可选开关：同名.txt / pass.txt / 密码.txt 等）
/// 5. 本地明文高频密码本（按历史命中次数降序）
pub fn build_password_chain(
    archive_path: &Path,
    comment_candidates: &[String],
    try_sidecar_txt: bool,
    password_book: &[PasswordEntry],
) -> Vec<PasswordCandidate> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();

    let mut push = |value: String, source: &str, from_book: bool| {
        // 密码本条目保留首尾空格（部分真实密码含前导/尾随空格），其余启发式线索做 trim
        let candidate = if from_book {
            value
        } else {
            value.trim().to_string()
        };
        if !candidate.is_empty() && candidate.len() <= 128 && seen.insert(candidate.clone()) {
            chain.push(PasswordCandidate {
                value: candidate,
                source_label: source.to_string(),
                from_book,
            });
        }
    };

    // Tier 1: 注释正则提取候选
    for c in comment_candidates {
        push(c.clone(), "注释提示", false);
    }

    // Tier 2: 直接父文件夹名（自动过滤泛用目录名）
    if let Some(parent_name) = archive_path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    {
        let lower = parent_name.trim().to_ascii_lowercase();
        if !lower.is_empty() && !GENERIC_PARENT_DIRS.contains(&lower.as_str()) {
            push(parent_name.to_string(), "父文件夹名", false);
        }
    }

    // Tier 3: 压缩包原文件名本身（去分卷主干 -> 去后缀主干 -> 完整文件名）
    if let Some(file_name) = archive_path.file_name().and_then(|n| n.to_str()) {
        let stem = strip_archive_stem(file_name);
        if !stem.is_empty() {
            push(stem, "压缩包名", false);
        }
        if let Some(os_stem) = archive_path.file_stem().and_then(|s| s.to_str()) {
            push(os_stem.to_string(), "压缩包名", false);
        }
        push(file_name.to_string(), "压缩包全名", false);
    }

    // Tier 4: 同目录旁车 .txt
    if try_sidecar_txt {
        for cand in collect_sidecar_txt_candidates(archive_path) {
            push(cand, "旁车 .txt", false);
        }
    }

    // Tier 5: 本地明文高频密码本（已按 hits 降序）
    for entry in password_book {
        let label = if entry.note.is_empty() {
            "本地密码本".to_string()
        } else {
            format!("密码本({})", entry.note)
        };
        push(entry.password.clone(), &label, true);
    }

    chain
}

fn strip_archive_stem(file_name: &str) -> String {
    let lower = file_name.to_ascii_lowercase();
    for ext in [
        ".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst", ".7z.001", ".zip.001", ".rar.001",
    ] {
        if lower.ends_with(ext) && file_name.len() > ext.len() {
            return file_name[..file_name.len() - ext.len()].to_string();
        }
    }
    if let Some(pos) = lower.rfind(".part") {
        if lower.ends_with(".rar") && pos > 0 {
            return file_name[..pos].to_string();
        }
    }
    Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name)
        .to_string()
}

fn collect_sidecar_txt_candidates(archive_path: &Path) -> Vec<String> {
    let Some(parent) = archive_path.parent() else {
        return Vec::new();
    };
    let stem = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .map(strip_archive_stem)
        .unwrap_or_default();

    let mut txt_paths: Vec<PathBuf> = Vec::new();
    if !stem.is_empty() {
        txt_paths.push(parent.join(format!("{stem}.txt")));
    }
    for fixed in [
        "pass.txt",
        "password.txt",
        "pw.txt",
        "密码.txt",
        "解压密码.txt",
        "パスワード.txt",
    ] {
        txt_paths.push(parent.join(fixed));
    }

    let mut results = Vec::new();
    let mut seen_files = HashSet::new();

    for path in txt_paths {
        if !path.is_file() || !seen_files.insert(path.clone()) {
            continue;
        }
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        let mut buf = vec![0u8; 8192];
        let Ok(n) = file.read(&mut buf) else {
            continue;
        };
        buf.truncate(n);
        let text = decode_text_auto(&buf);

        // 先提取正则密码提示
        let (hints, _) = extract_password_hints(&text);
        results.extend(hints);

        // 再把很短的非空单行内容（常见：整个 txt 里就写了一行密码）加入候选
        for line in text.lines().take(8) {
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed.len() <= 48 && !trimmed.contains("http://") && !trimmed.contains("https://") {
                results.push(trimmed.to_string());
            }
        }
    }

    results
}

fn decode_text_auto(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.trim_start_matches('\u{feff}').to_string();
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let enc = detector.guess(None, true);
    if enc == SHIFT_JIS {
        SHIFT_JIS.decode(bytes).0.into_owned()
    } else if enc == UTF_8 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        GBK.decode(bytes).0.into_owned()
    }
}

/// 极速单密码验证：
/// - 加密头：`7z l -slt -p<pwd>` / `UnRAR l -p<pwd>` 毫秒级验证
/// - 仅加密内容：严禁全量 `7z t`，仅针对 `probe_file`（固实包首个 / 非固实最小）单文件验证
#[allow(clippy::too_many_arguments)]
pub async fn verify_password_fast(
    sevenzip_path: Option<&Path>,
    sevenzip_supports_mcp: bool,
    unrar_path: Option<&Path>,
    prefer_unrar: bool,
    archive_path: &Path,
    format: ArchiveFormat,
    codepage: Option<u32>,
    header_encrypted: bool,
    probe_file: Option<&str>,
    password: &str,
) -> VerifyResult {
    // 若用户强制 RAR 走 UnRAR，则直接优先使用 UnRAR 验证
    if prefer_unrar && format.is_rar() {
        if let Some(unrar) = unrar_path {
            return verify_password_via_unrar(unrar, archive_path, header_encrypted, probe_file, password).await;
        }
    }

    if let Some(sz) = sevenzip_path {
        let mut cmd = Command::new(sz);
        apply_no_window_tokio(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        if header_encrypted {
            cmd.arg("l")
                .arg("-slt")
                .arg("-sccUTF-8")
                .arg("-y")
                .arg(format!("-p{password}"))
                .arg("--")
                .arg(archive_path);
        } else {
            cmd.arg("t")
                .arg("-sccUTF-8")
                .arg("-y")
                .arg(format!("-p{password}"));
            if sevenzip_supports_mcp && matches!(format, ArchiveFormat::Zip | ArchiveFormat::Tar) {
                if let Some(cp) = codepage {
                    cmd.arg(format!("-mcp={cp}"));
                }
            }
            cmd.arg("--").arg(archive_path);
            if let Some(target_file) = probe_file {
                cmd.arg(target_file);
            }
        }

        match cmd.output().await {
            Ok(out) if out.status.success() => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                // 防止 `7z t archive probe_file` 因编码/路径偏差匹配 0 文件而误返回退出码 0
                if !header_encrypted
                    && probe_file.is_some()
                    && stdout.to_ascii_lowercase().contains("no files to process")
                {
                    return VerifyResult::ArchiveBroken(
                        "单文件试密目标未匹配（请检查编码设置或重新预读）".to_string(),
                    );
                }
                return VerifyResult::Matched;
            }
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stdout = String::from_utf8_lossy(&out.stdout);
                let combined = format!("{stderr}\n{stdout}");
                let lower = combined.to_ascii_lowercase();
                if lower.contains("wrong password")
                    || lower.contains("cannot open encrypted archive")
                    || lower.contains("can not open encrypted archive")
                    || lower.contains("data error in encrypted file")
                    || lower.contains("crc failed in encrypted file")
                {
                    return VerifyResult::WrongPassword;
                }
                if lower.contains("missing volume")
                    || lower.contains("unexpected end of archive")
                    || lower.contains("can not open the file as archive")
                {
                    // RAR 遇到旧版 7z 无法打开时，自动回退 UnRAR 验证
                    if format.is_rar() {
                        if let Some(unrar) = unrar_path {
                            return verify_password_via_unrar(
                                unrar,
                                archive_path,
                                header_encrypted,
                                probe_file,
                                password,
                            )
                            .await;
                        }
                    }
                    return VerifyResult::ArchiveBroken(
                        stderr
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("压缩包损坏或缺少分卷")
                            .trim()
                            .to_string(),
                    );
                }
                // 部分旧 ZIP 密码错时可能仅返回 CRC Failed，归为 WrongPassword 继续尝试
                if lower.contains("crc failed") || lower.contains("data error") {
                    return VerifyResult::WrongPassword;
                }
                return VerifyResult::WrongPassword;
            }
            Err(e) => {
                if format.is_rar() {
                    if let Some(unrar) = unrar_path {
                        return verify_password_via_unrar(
                            unrar,
                            archive_path,
                            header_encrypted,
                            probe_file,
                            password,
                        )
                        .await;
                    }
                }
                return VerifyResult::ArchiveBroken(format!("执行 7z 验证失败: {e}"));
            }
        }
    }

    if format.is_rar() {
        if let Some(unrar) = unrar_path {
            return verify_password_via_unrar(
                unrar,
                archive_path,
                header_encrypted,
                probe_file,
                password,
            )
            .await;
        }
    }

    VerifyResult::ArchiveBroken("未检测到可用解压引擎".to_string())
}

async fn verify_password_via_unrar(
    unrar: &Path,
    archive_path: &Path,
    header_encrypted: bool,
    probe_file: Option<&str>,
    password: &str,
) -> VerifyResult {
    let mut cmd = Command::new(unrar);
    apply_no_window_tokio(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if header_encrypted {
        cmd.arg("l")
            .arg("-y")
            .arg(format!("-p{password}"))
            .arg("--")
            .arg(archive_path);
    } else {
        cmd.arg("t")
            .arg("-y")
            .arg(format!("-p{password}"))
            .arg("--")
            .arg(archive_path);
        if let Some(target_file) = probe_file {
            cmd.arg(target_file);
        }
    }

    match cmd.output().await {
        Ok(out) if out.status.success() => {
            let stdout = decode_unrar_console(&out.stdout);
            if !header_encrypted
                && probe_file.is_some()
                && (stdout.to_ascii_lowercase().contains("no files to extract")
                    || stdout.contains("没有可"))
            {
                return VerifyResult::ArchiveBroken("UnRAR 单文件试密目标未匹配".to_string());
            }
            VerifyResult::Matched
        }
        Ok(out) => {
            let stderr = decode_unrar_console(&out.stderr);
            let lower = stderr.to_ascii_lowercase();
            if out.status.code() == Some(11)
                || lower.contains("incorrect password")
                || lower.contains("wrong password")
                || stderr.contains("密码错误")
                || stderr.contains("错误的密码")
            {
                return VerifyResult::WrongPassword;
            }
            if lower.contains("cannot find volume") || stderr.contains("缺少") {
                return VerifyResult::ArchiveBroken("RAR 缺少分卷".to_string());
            }
            VerifyResult::WrongPassword
        }
        Err(e) => VerifyResult::ArchiveBroken(format!("执行 UnRAR 验证失败: {e}")),
    }
}

/// 依次执行分层试密链
#[allow(clippy::too_many_arguments)]
pub async fn run_password_chain<F>(
    candidates: &[PasswordCandidate],
    sevenzip_path: Option<&Path>,
    sevenzip_supports_mcp: bool,
    unrar_path: Option<&Path>,
    prefer_unrar: bool,
    archive_path: &Path,
    format: ArchiveFormat,
    codepage: Option<u32>,
    header_encrypted: bool,
    probe_file: Option<&str>,
    mut on_attempt: F,
) -> ChainOutcome
where
    F: FnMut(usize, usize, &str),
{
    let total = candidates.len();
    for (idx, cand) in candidates.iter().enumerate() {
        on_attempt(idx + 1, total, &cand.source_label);
        match verify_password_fast(
            sevenzip_path,
            sevenzip_supports_mcp,
            unrar_path,
            prefer_unrar,
            archive_path,
            format,
            codepage,
            header_encrypted,
            probe_file,
            &cand.value,
        )
        .await
        {
            VerifyResult::Matched => {
                return ChainOutcome::Matched {
                    password: cand.value.clone(),
                    source_label: cand.source_label.clone(),
                    from_book: cand.from_book,
                };
            }
            VerifyResult::WrongPassword => continue,
            VerifyResult::ArchiveBroken(reason) => {
                return ChainOutcome::ArchiveBroken(reason);
            }
        }
    }

    ChainOutcome::NotFound { tried_count: total }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_prioritized_deduped_chain_and_skips_generic_parent() {
        let book = vec![PasswordEntry {
            password: "common_pw".into(),
            note: "某站常用".into(),
            hits: 10,
            last_used: None,
        }];
        let p1 = Path::new(r"C:\Users\me\Downloads\MyGame.part1.rar");
        let chain1 = build_password_chain(p1, &["hint_pw".into()], false, &book);
        let vals1: Vec<&str> = chain1.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(vals1[0], "hint_pw");
        assert!(!vals1.contains(&"Downloads"));
        assert!(vals1.contains(&"MyGame"));
        assert_eq!(*vals1.last().unwrap(), "common_pw");

        let p2 = Path::new(r"D:\Collections\Alice2026\pack.7z.001");
        let chain2 = build_password_chain(p2, &[], false, &book);
        assert_eq!(chain2[0].value, "Alice2026");
        assert_eq!(chain2[0].source_label, "父文件夹名");
        assert_eq!(chain2[1].value, "pack");
    }
}
