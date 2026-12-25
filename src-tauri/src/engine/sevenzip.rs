use crate::scanner::magic::ArchiveFormat;
use regex::Regex;
use std::path::Path;
use std::process::Stdio;
use std::sync::OnceLock;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtractErrorKind {
    WrongPassword,
    CorruptOrMissingVolume,
    UnsupportedSwitch,
    ProcessFailed,
}

#[derive(Debug, Clone)]
pub struct ExtractOutcome {
    pub success: bool,
    pub error_kind: Option<ExtractErrorKind>,
    pub message: String,
    pub engine_used: String,
}

#[derive(Debug, Clone)]
pub struct ProgressUpdate {
    pub percent: u8,
    pub current_file: Option<String>,
}

/// Windows 下禁止弹出控制台黑框
#[cfg(target_os = "windows")]
pub fn apply_no_window_tokio(cmd: &mut Command) {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub fn apply_no_window_tokio(_cmd: &mut Command) {}

#[cfg(target_os = "windows")]
pub fn apply_no_window_std(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub fn apply_no_window_std(_cmd: &mut std::process::Command) {}

/// 探测 7z.exe 版本并判断是否支持 `-mcp=` 参数（需 7-Zip 22.00+）
pub fn probe_7z_version(sevenzip_path: &Path) -> (Option<String>, bool) {
    let mut cmd = std::process::Command::new(sevenzip_path);
    apply_no_window_std(&mut cmd);
    cmd.arg("i")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let Ok(output) = cmd.output() else {
        return (None, false);
    };
    let text = String::from_utf8_lossy(&output.stdout);
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"7-Zip(?:\s*\([^\)]+\))?\s+(\d+)\.(\d+)").unwrap());

    if let Some(caps) = re.captures(&text) {
        let major: u32 = caps[1].parse().unwrap_or(0);
        let minor: u32 = caps[2].parse().unwrap_or(0);
        let ver_str = format!("{}.{:02}", major, minor);
        let supports_mcp = major >= 22;
        (Some(ver_str), supports_mcp)
    } else {
        (None, false)
    }
}

/// 使用 7z.exe 解压：
/// - 强制 CREATE_NO_WINDOW + Stdio::null()
/// - 强制 `-bsp1 -bso1 -bse2 -sccUTF-8 -scsUTF-8 -y -aoa`
/// - 无密码传 `"-p"`（严禁手动包双引号）
/// - 按字节流切分 `\r` / `\n` / `\x08` 实时解析进度百分比
#[allow(clippy::too_many_arguments)]
pub async fn extract_with_7z<F>(
    sevenzip_path: &Path,
    supports_mcp: bool,
    archive_path: &Path,
    format: ArchiveFormat,
    output_dir: &Path,
    password: Option<&str>,
    codepage: Option<u32>,
    listfile: Option<&Path>,
    mut on_progress: F,
) -> ExtractOutcome
where
    F: FnMut(ProgressUpdate) + Send,
{
    if let Err(e) = std::fs::create_dir_all(output_dir) {
        return ExtractOutcome {
            success: false,
            error_kind: Some(ExtractErrorKind::ProcessFailed),
            message: format!("创建输出目录失败: {e}"),
            engine_used: "7z".to_string(),
        };
    }

    let mut cmd = Command::new(sevenzip_path);
    apply_no_window_tokio(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    cmd.arg("x")
        .arg("-bsp1")
        .arg("-bso1")
        .arg("-bse2")
        .arg("-sccUTF-8")
        .arg("-scsUTF-8")
        .arg("-y")
        .arg("-aoa")
        .arg(format!("-p{}", password.unwrap_or("")));

    // `-mcp=` 仅对支持的 7z 版本及 ZIP/TAR 格式下发，防止旧版本报错
    if supports_mcp && matches!(format, ArchiveFormat::Zip | ArchiveFormat::Tar) {
        if let Some(cp) = codepage {
            cmd.arg(format!("-mcp={cp}"));
        }
    }

    cmd.arg(format!("-o{}", output_dir.to_string_lossy()))
        .arg("--")
        .arg(archive_path);

    // 迷你 WizTree 过滤：通过 UTF-8 @listfile.txt 精准解压选中文件，未勾选文件绝不落盘
    if let Some(lf) = listfile {
        cmd.arg(format!("@{}", lf.to_string_lossy()));
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return ExtractOutcome {
                success: false,
                error_kind: Some(ExtractErrorKind::ProcessFailed),
                message: format!("启动 7z.exe 失败: {e}"),
                engine_used: "7z".to_string(),
            };
        }
    };

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    // 并发读取 stderr 防止管道缓冲写满死锁
    let stderr_handle = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(ref mut err) = stderr {
            let _ = err.read_to_end(&mut buf).await;
        }
        String::from_utf8_lossy(&buf).into_owned()
    });

    // 字节流分块读取 stdout，按 \r / \n / \x08 切分解析实时进度（严禁 BufRead::lines）
    let mut stdout_tail = String::new();
    let mut last_percent: u8 = 0;
    let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_millis(100))
        .unwrap_or_else(std::time::Instant::now);

    if let Some(ref mut out) = stdout {
        let mut chunk = [0u8; 1024];
        let mut pending = Vec::<u8>::new();

        loop {
            match out.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    for &b in &chunk[..n] {
                        if b == b'\r' || b == b'\n' {
                            if !pending.is_empty() {
                                let segment = clean_backspaces(&pending);
                                pending.clear();
                                if let Some(upd) = parse_7z_progress_segment(&segment) {
                                    let now = std::time::Instant::now();
                                    let is_edge = upd.percent == 0 || upd.percent == 100;
                                    let changed =
                                        upd.percent != last_percent || upd.current_file.is_some();
                                    if changed
                                        && (is_edge
                                            || upd.percent != last_percent
                                            || now.duration_since(last_emit).as_millis() >= 60)
                                    {
                                        last_percent = upd.percent;
                                        last_emit = now;
                                        on_progress(upd);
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
            let segment = clean_backspaces(&pending);
            if let Some(upd) = parse_7z_progress_segment(&segment) {
                on_progress(upd);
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
            engine_used: "7z".to_string(),
        },
        Ok(st) => {
            let combined = format!("{}\n{}", stderr_text, stdout_tail);
            let kind = classify_7z_error(&combined);
            let msg = build_concise_error_msg(kind, &stderr_text, st.code());
            ExtractOutcome {
                success: false,
                error_kind: Some(kind),
                message: msg,
                engine_used: "7z".to_string(),
            }
        }
        Err(e) => ExtractOutcome {
            success: false,
            error_kind: Some(ExtractErrorKind::ProcessFailed),
            message: format!("等待 7z.exe 进程异常: {e}"),
            engine_used: "7z".to_string(),
        },
    }
}

/// 按合法 UTF-8 字符边界安全裁剪尾部日志缓冲，严禁按裸字节索引 drain 导致多字节中日文 panic
pub fn trim_tail_utf8(buf: &mut String, max_bytes: usize, drop_target: usize) {
    if buf.len() <= max_bytes {
        return;
    }
    let mut cut = drop_target.min(buf.len());
    while cut < buf.len() && !buf.is_char_boundary(cut) {
        cut += 1;
    }
    buf.drain(..cut);
}

fn clean_backspaces(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    let mut cleaned = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch == '\x08' {
            cleaned.pop();
        } else {
            cleaned.push(ch);
        }
    }
    cleaned
}

fn parse_7z_progress_segment(segment: &str) -> Option<ProgressUpdate> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?:^|\s)(\d{1,3})%(?:\s+\d+)?(?:\s*-\s*(.+))?$").unwrap());
    let trimmed = segment.trim();
    let caps = re.captures(trimmed)?;
    let pct: u8 = caps[1].parse::<u8>().ok()?.min(100);
    let current_file = caps
        .get(2)
        .map(|m| m.as_str().trim().to_string())
        .filter(|s| !s.is_empty());
    Some(ProgressUpdate {
        percent: pct,
        current_file,
    })
}

fn classify_7z_error(combined: &str) -> ExtractErrorKind {
    let lower = combined.to_ascii_lowercase();
    if lower.contains("wrong password")
        || lower.contains("cannot open encrypted archive")
        || lower.contains("data error in encrypted file")
        || lower.contains("crc failed in encrypted file")
    {
        return ExtractErrorKind::WrongPassword;
    }
    if lower.contains("unsupported switch") || lower.contains("incorrect command line") {
        return ExtractErrorKind::UnsupportedSwitch;
    }
    if lower.contains("headers error")
        || lower.contains("unexpected end")
        || lower.contains("missing volume")
        || lower.contains("crc failed")
        || lower.contains("data error")
        || lower.contains("can not open the file as archive")
    {
        return ExtractErrorKind::CorruptOrMissingVolume;
    }
    ExtractErrorKind::ProcessFailed
}

fn build_concise_error_msg(kind: ExtractErrorKind, stderr: &str, code: Option<i32>) -> String {
    let first_err = stderr
        .lines()
        .map(str::trim)
        .find(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("error:") || low.contains("wrong password") || low.contains("cannot")
        })
        .unwrap_or("");

    match kind {
        ExtractErrorKind::WrongPassword => "需要密码或密码错误".to_string(),
        ExtractErrorKind::CorruptOrMissingVolume => {
            if first_err.is_empty() {
                "压缩包损坏或缺少分卷".to_string()
            } else {
                format!("压缩包损坏/缺分卷: {first_err}")
            }
        }
        ExtractErrorKind::UnsupportedSwitch => format!("7z 参数不受支持（请升级 7-Zip）: {first_err}"),
        ExtractErrorKind::ProcessFailed => {
            if first_err.is_empty() {
                format!("7z 退出异常 (code: {:?})", code)
            } else {
                first_err.to_string()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_7z_progress_segments() {
        let u1 = parse_7z_progress_segment(" 42% 15 - dir/sub/video.mp4").unwrap();
        assert_eq!(u1.percent, 42);
        assert_eq!(u1.current_file.as_deref(), Some("dir/sub/video.mp4"));

        let u2 = parse_7z_progress_segment("100%").unwrap();
        assert_eq!(u2.percent, 100);
        assert_eq!(u2.current_file, None);
    }

    #[test]
    fn classifies_7z_errors() {
        assert_eq!(
            classify_7z_error("ERROR: Wrong password : secret.zip"),
            ExtractErrorKind::WrongPassword
        );
        assert_eq!(
            classify_7z_error("ERROR: Headers Error\nUnexpected end of archive"),
            ExtractErrorKind::CorruptOrMissingVolume
        );
    }

    #[test]
    fn trims_multibyte_utf8_tail_without_panicking() {
        let mut s = "中".repeat(2000); // 6000 bytes, every char is 3 bytes (2048 is NOT a char boundary)
        trim_tail_utf8(&mut s, 4096, 2048);
        assert!(s.len() < 4096);
        assert!(s.chars().all(|c| c == '中'));
    }
}
