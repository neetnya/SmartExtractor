use crate::engine::sevenzip::{
    apply_no_window_std, apply_no_window_tokio, trim_tail_utf8, ExtractErrorKind, ExtractOutcome,
    ProgressUpdate,
};
use chardetng::EncodingDetector;
use encoding_rs::{GBK, SHIFT_JIS};
use regex::Regex;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

/// 解码 Windows 下 UnRAR.exe 的控制台输出（默认常为系统 ANSI/OEM 如 GBK，兜底防乱码）
pub fn decode_unrar_console(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let enc = detector.guess(None, false);
    if enc == SHIFT_JIS {
        SHIFT_JIS.decode(bytes).0.into_owned()
    } else {
        GBK.decode(bytes).0.into_owned()
    }
}

pub fn probe_unrar_version(unrar_path: &Path) -> Option<String> {
    let mut cmd = std::process::Command::new(unrar_path);
    apply_no_window_std(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(output) = cmd.output() else {
        return None;
    };
    let text = decode_unrar_console(&output.stdout);
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)UNRAR\s+(\d+\.\d+)").unwrap());
    re.captures(&text).map(|c| c[1].to_string())
}

/// 使用 UnRAR.exe 解压：
/// - 强制 CREATE_NO_WINDOW + Stdio::null()
/// - 无密码传 `"-p-"` 防止交互挂起
/// - 输出目录保证以 `\` 结尾（UnRAR 硬要求）
/// - 按字节流切分 `\r` / `\n` / `\x08` 实时解析进度，并做 ANSI/GBK 编码兜底解码
#[allow(clippy::too_many_arguments)]
pub async fn extract_with_unrar<F>(
    unrar_path: &Path,
    archive_path: &Path,
    output_dir: &Path,
    password: Option<&str>,
    is_fallback: bool,
    listfile: Option<&Path>,
    mut on_progress: F,
) -> ExtractOutcome
where
    F: FnMut(ProgressUpdate) + Send,
{
    let engine_label = if is_fallback {
        "UnRAR (Fallback)".to_string()
    } else {
        "UnRAR".to_string()
    };

    if let Err(e) = std::fs::create_dir_all(output_dir) {
        return ExtractOutcome {
            success: false,
            error_kind: Some(ExtractErrorKind::ProcessFailed),
            message: format!("创建输出目录失败: {e}"),
            engine_used: engine_label,
        };
    }

    let mut out_dir_str = output_dir.to_string_lossy().to_string();
    if !out_dir_str.ends_with('\\') && !out_dir_str.ends_with('/') {
        out_dir_str.push('\\');
    }

    let mut cmd = Command::new(unrar_path);
    apply_no_window_tokio(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    cmd.arg("x").arg("-y").arg("-o+");

    if listfile.is_some() {
        // UnRAR 列表文件强制 UTF-8
        cmd.arg("-scul");
    }

    if let Some(pwd) = password {
        if pwd.is_empty() {
            cmd.arg("-p-");
        } else {
            cmd.arg(format!("-p{pwd}"));
        }
    } else {
        cmd.arg("-p-");
    }

    cmd.arg("--").arg(archive_path);
    if let Some(lf) = listfile {
        cmd.arg(format!("@{}", lf.to_string_lossy()));
    }
    cmd.arg(&out_dir_str);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ExtractOutcome {
                success: false,
                error_kind: Some(ExtractErrorKind::ProcessFailed),
                message: format!("启动 UnRAR.exe 失败: {e}"),
                engine_used: engine_label,
            };
        }
    };

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let stderr_handle = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut err) = stderr {
            let _ = err.read_to_end(&mut buf).await;
        }
        decode_unrar_console(&buf)
    });

    let mut stdout_tail = String::new();
    let mut last_percent: u8 = 0;

    if let Some(ref mut out) = stdout {
        let mut chunk = [0u8; 1024];
        let mut pending = Vec::<u8>::new();

        loop {
            match out.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &chunk[..n] {
                        if b == b'\r' || b == b'\n' || b == b'\x08' {
                            if !pending.is_empty() {
                                let segment = decode_unrar_console(&pending);
                                pending.clear();
                                if let Some(pct) = parse_unrar_percent(&segment) {
                                    if pct != last_percent {
                                        last_percent = pct;
                                        on_progress(ProgressUpdate {
                                            percent: pct,
                                            current_file: None,
                                        });
                                    }
                                } else if !segment.trim().is_empty() {
                                    trim_tail_utf8(&mut stdout_tail, 4096, 2048);
                                    stdout_tail.push_str(segment.trim());
                                    stdout_tail.push('\n');
                                }
                            }
                        } else {
                            pending.push(b);
                        }
                    }
                }
                Err(_) => break,
            }
        }
        if !pending.is_empty() {
            let segment = decode_unrar_console(&pending);
            if let Some(pct) = parse_unrar_percent(&segment) {
                if pct != last_percent {
                    on_progress(ProgressUpdate {
                        percent: pct,
                        current_file: None,
                    });
                }
            } else if !segment.trim().is_empty() {
                trim_tail_utf8(&mut stdout_tail, 4096, 2048);
                stdout_tail.push_str(segment.trim());
            }
        }
    }

    let status = child.wait().await;
    let stderr_text = stderr_handle.await.unwrap_or_default();

    match status {
        Ok(st) if st.success() => ExtractOutcome {
            success: true,
            error_kind: None,
            message: "解压完成".to_string(),
            engine_used: engine_label,
        },
        Ok(st) => {
            let code = st.code();
            let combined = format!("{}\n{}", stderr_text, stdout_tail);
            let kind = classify_unrar_error(&stderr_text, &combined, code);
            let msg = match kind {
                ExtractErrorKind::WrongPassword => "需要密码或密码错误".to_string(),
                ExtractErrorKind::CorruptOrMissingVolume => {
                    format!(
                        "RAR 损坏或缺少分卷: {}",
                        first_meaningful_line(&stderr_text).unwrap_or("校验失败")
                    )
                }
                _ => {
                    let detail = first_meaningful_line(&stderr_text)
                        .or_else(|| first_meaningful_line(&stdout_tail))
                        .unwrap_or("解压失败");
                    format!("UnRAR 失败 (code {:?}): {detail}", code)
                }
            };
            ExtractOutcome {
                success: false,
                error_kind: Some(kind),
                message: msg,
                engine_used: engine_label,
            }
        }
        Err(e) => ExtractOutcome {
            success: false,
            error_kind: Some(ExtractErrorKind::ProcessFailed),
            message: format!("等待 UnRAR.exe 进程异常: {e}"),
            engine_used: engine_label,
        },
    }
}

fn parse_unrar_percent(segment: &str) -> Option<u8> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(\d{1,3})%").unwrap());
    let caps = re.captures(segment)?;
    Some(caps[1].parse::<u8>().ok()?.min(100))
}

fn classify_unrar_error(stderr: &str, combined: &str, exit_code: Option<i32>) -> ExtractErrorKind {
    // UnRAR 退出码 11 为密码错误
    if exit_code == Some(11) {
        return ExtractErrorKind::WrongPassword;
    }
    // 优先在 stderr 匹配明确密码错误短语，避免压缩包内含 `password.txt` / `加密说明.txt` 文件名导致误判
    let stderr_lower = stderr.to_ascii_lowercase();
    if stderr_lower.contains("incorrect password")
        || stderr_lower.contains("wrong password")
        || stderr_lower.contains("password is incorrect")
        || stderr_lower.contains("corrupt file or wrong password")
        || stderr.contains("密码错误")
        || stderr.contains("错误的密码")
        || stderr.contains("需要密码")
    {
        return ExtractErrorKind::WrongPassword;
    }
    let lower = combined.to_ascii_lowercase();
    if lower.contains("checksum error")
        || lower.contains("corrupt")
        || lower.contains("unexpected end")
        || lower.contains("cannot find volume")
        || combined.contains("校验和错误")
        || combined.contains("损坏")
        || combined.contains("缺少")
    {
        return ExtractErrorKind::CorruptOrMissingVolume;
    }
    ExtractErrorKind::ProcessFailed
}

fn first_meaningful_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("UNRAR"))
}
