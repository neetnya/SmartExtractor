use crate::engine::sevenzip::apply_no_window_std;
use crate::engine::unrar::decode_unrar_console;
use crate::scanner::magic::ArchiveFormat;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasswordHintMatch {
    pub candidate: String,
    pub label: String,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CommentInfo {
    pub text: Option<String>,
    pub source: String,
    pub password_candidates: Vec<String>,
    pub hints: Vec<PasswordHintMatch>,
}

/// 从任意注释/文本中提取中/日/英常见密码提示候选词（带字节区间供前端精准高亮）
pub fn extract_password_hints(text: &str) -> (Vec<String>, Vec<PasswordHintMatch>) {
    static HINT_RE: OnceLock<Regex> = OnceLock::new();
    // 匹配 pw / pass / password / pwd / 密码 / 解压密码 / 解压码 / 提取码 / パスワード / 解凍パス / パス
    let re = HINT_RE.get_or_init(|| {
        Regex::new(
            r#"(?im)(?:^|[\s(\[【（,，;；/\\])(解压密码|解壓密碼|解压码|解壓碼|提取码|提取碼|密码|密碼|解凍パスワード|解凍パス|パスワード|パス|password|passwd|pass|pwd|pw)\s*[:：=＝>→\-]\s*([^\r\n]+)"#,
        )
        .unwrap()
    });

    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    let mut hints = Vec::new();

    for caps in re.captures_iter(text) {
        let Some(label_m) = caps.get(1) else {
            continue;
        };
        let Some(val_m) = caps.get(2) else {
            continue;
        };
        let raw_val = val_m.as_str().trim();
        if raw_val.is_empty() {
            continue;
        }

        // 剥离成对引号/括号并切出首个 token（若整段很短则两者都纳入候选）
        let cleaned_line = strip_wrapping_delimiters(raw_val);
        let primary_token = extract_primary_token(&cleaned_line);

        let display_cand = if !primary_token.is_empty() {
            primary_token.clone()
        } else {
            cleaned_line.clone()
        };

        if !display_cand.is_empty() && display_cand.len() <= 128 {
            // 计算精确命中词在原文中的 UTF-16 码元区间，供前端 JS `String.slice(start, end)` 无偏差高亮
            let byte_offset_in_val = val_m
                .as_str()
                .find(&display_cand)
                .unwrap_or(0);
            let match_byte_start = val_m.start() + byte_offset_in_val;
            let match_byte_end = match_byte_start + display_cand.len();
            let highlight_start = utf8_byte_to_utf16_index(text, match_byte_start);
            let highlight_end = utf8_byte_to_utf16_index(text, match_byte_end);
            hints.push(PasswordHintMatch {
                candidate: display_cand.clone(),
                label: label_m.as_str().to_string(),
                start: highlight_start,
                end: highlight_end,
            });
            if seen.insert(display_cand.clone()) {
                candidates.push(display_cand);
            }
        }

        // 若整行与首 token 不同且不长（可能含空格的密码），也加入次级候选
        if !cleaned_line.is_empty()
            && cleaned_line.len() <= 64
            && seen.insert(cleaned_line.clone())
        {
            candidates.push(cleaned_line);
        }
    }

    (candidates, hints)
}

fn strip_wrapping_delimiters(s: &str) -> String {
    let mut cur = s.trim();
    for (open, close) in [
        ('"', '"'),
        ('\'', '\''),
        ('`', '`'),
        ('「', '」'),
        ('『', '』'),
        ('【', '】'),
        ('[', ']'),
        ('(', ')'),
        ('（', '）'),
        ('<', '>'),
        ('《', '》'),
    ] {
        if cur.starts_with(open) && cur.ends_with(close) && cur.len() > open.len_utf8() + close.len_utf8()
        {
            cur = &cur[open.len_utf8()..cur.len() - close.len_utf8()];
            cur = cur.trim();
        }
    }
    cur.to_string()
}

fn extract_primary_token(s: &str) -> String {
    // 遇到明显分隔符（空格/全角空格/中文逗号/分号/括号注释）截断首词
    let token = s
        .split(|c: char| {
            c.is_whitespace() || matches!(c, '\u{3000}' | '，' | '；' | '（' | '(' | '【')
        })
        .next()
        .unwrap_or("")
        .trim();
    strip_wrapping_delimiters(token)
}

fn utf8_byte_to_utf16_index(text: &str, byte_idx: usize) -> usize {
    text[..byte_idx.min(text.len())].encode_utf16().count()
}

/// 将 `7z l -slt` 输出安全拆分为 `(archive_header, entries_body)`，
/// 严格忽略位于 `Comment = { ... }` 块内部的 `----------` 分隔线。
pub fn split_7z_slt_header_and_body(slt_output: &str) -> (&str, &str) {
    let mut in_comment_brace = false;
    let mut offset = 0usize;

    for raw_line in slt_output.split_inclusive('\n') {
        let trimmed = raw_line.trim();
        if !in_comment_brace {
            if trimmed == "Comment = {" {
                in_comment_brace = true;
            } else if trimmed == "Comment =" {
                // 下一行可能是 `{`
            } else if trimmed == "{" {
                // 检查前文是否刚出现 `Comment =`
                let prefix = slt_output[..offset].trim_end();
                if prefix.ends_with("Comment =") {
                    in_comment_brace = true;
                }
            } else if trimmed == "----------" {
                let body_start = offset + raw_line.len();
                return (&slt_output[..offset], &slt_output[body_start..]);
            }
        } else if trimmed == "}" {
            in_comment_brace = false;
        }
        offset += raw_line.len();
    }

    (slt_output, "")
}

/// 从 `7z l -slt` 输出的归档头部解析 `Comment = ...` 多行块
pub fn parse_7z_slt_comment(slt_output: &str) -> Option<String> {
    let (header_part, _) = split_7z_slt_header_and_body(slt_output);
    let mut lines = header_part.lines();
    let mut comment_lines: Vec<String> = Vec::new();
    let mut in_comment = false;

    let mut in_brace_block = false;
    while let Some(line) = lines.next() {
        if !in_comment {
            if let Some(rest) = line.strip_prefix("Comment =") {
                in_comment = true;
                let trimmed = rest.trim_start();
                if trimmed == "{" {
                    in_brace_block = true;
                } else if !trimmed.is_empty() {
                    comment_lines.push(trimmed.to_string());
                }
            }
        } else if in_brace_block {
            if line.trim() == "}" {
                break;
            }
            comment_lines.push(line.to_string());
        } else if comment_lines.is_empty() && line.trim() == "{" {
            in_brace_block = true;
        } else {
            // 非花括号模式下遇到下一个 `Key = Value` 即结束
            if line.contains(" = ") {
                break;
            }
            comment_lines.push(line.to_string());
        }
    }

    let joined = comment_lines.join("\n").trim().to_string();
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// 通过 UnRAR.exe 读取 RAR 注释（对 RAR5/RAR4 注释兼容性最好，带 Windows OEM/GBK 解码兜底）
pub fn read_rar_comment_via_unrar(
    unrar_path: &Path,
    archive_path: &Path,
    password: Option<&str>,
) -> Option<String> {
    let mut cmd = Command::new(unrar_path);
    apply_no_window_std(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    cmd.arg("l").arg("-y");
    if let Some(pwd) = password.filter(|p| !p.is_empty()) {
        cmd.arg(format!("-p{pwd}"));
    } else {
        cmd.arg("-p-");
    }
    cmd.arg("--").arg(archive_path);

    let output = cmd.output().ok()?;
    let decoded = decode_unrar_console(&output.stdout);

    // UnRAR `l` 输出中，注释位于 `Archive: ...`（或中文 `压缩文件: ...`）之后、`Details:` / `详情:` 或 `---` 表格线之前
    let mut lines = decoded.lines();
    let mut after_archive_line = false;
    let mut comment_buf = Vec::new();

    for line in lines.by_ref() {
        let trimmed = line.trim();
        if !after_archive_line {
            if trimmed.starts_with("Archive:") || trimmed.starts_with("压缩文件:") {
                after_archive_line = true;
            }
            continue;
        }
        if trimmed.starts_with("Details:")
            || trimmed.starts_with("详情:")
            || trimmed.starts_with("Attributes")
            || trimmed.starts_with("属性")
            || trimmed.starts_with("-----------")
        {
            break;
        }
        comment_buf.push(line);
    }

    let joined = comment_buf.join("\n").trim().to_string();
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// 统一构建 CommentInfo：ZIP 优先使用 EOCD 预读结果，RAR/7z 结合 `7z l -slt` 与 `UnRAR` 兜底
pub fn build_comment_info(
    format: ArchiveFormat,
    zip_eocd_comment: Option<&str>,
    slt_comment: Option<&str>,
    unrar_path: Option<&Path>,
    archive_path: &Path,
    password: Option<&str>,
) -> CommentInfo {
    let (text, source) = if format.is_zip() {
        if let Some(c) = zip_eocd_comment.filter(|s| !s.trim().is_empty()) {
            (Some(c.to_string()), "zip_eocd".to_string())
        } else if let Some(c) = slt_comment.filter(|s| !s.trim().is_empty()) {
            (Some(c.to_string()), "7z_slt".to_string())
        } else {
            (None, "none".to_string())
        }
    } else if let Some(c) = slt_comment.filter(|s| !s.trim().is_empty()) {
        (Some(c.to_string()), "7z_slt".to_string())
    } else if format.is_rar() {
        if let Some(unrar) = unrar_path {
            if let Some(c) = read_rar_comment_via_unrar(unrar, archive_path, password) {
                (Some(c), "unrar".to_string())
            } else {
                (None, "none".to_string())
            }
        } else {
            (None, "none".to_string())
        }
    } else {
        (None, "none".to_string())
    };

    let (password_candidates, hints) = match &text {
        Some(t) => extract_password_hints(t),
        None => (Vec::new(), Vec::new()),
    };

    CommentInfo {
        text,
        source,
        password_candidates,
        hints,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_multilingual_password_hints() {
        let text = "感谢下载本合集！\n解压密码：alice_2026\n解凍パス: 「galgame99」\nPW=hello-world (注意区分大小写)";
        let (cands, hints) = extract_password_hints(text);
        assert!(cands.contains(&"alice_2026".to_string()));
        assert!(cands.contains(&"galgame99".to_string()));
        assert!(cands.contains(&"hello-world".to_string()));
        assert_eq!(hints.len(), 3);
    }

    #[test]
    fn parses_multiline_7z_slt_comment() {
        let slt = "Path = test.rar\nType = Rar5\nComment =\n{\nLine 1\n----------\n密码: 123456\n}\nSolid = +\n----------\nPath = a.txt\n";
        let c = parse_7z_slt_comment(slt).unwrap();
        assert_eq!(c, "Line 1\n----------\n密码: 123456");
    }

    #[test]
    fn computes_utf16_hint_offsets_for_cjk_text() {
        let text = "解压密码：alice_2026";
        let (_, hints) = extract_password_hints(text);
        assert_eq!(hints.len(), 1);
        let utf16: Vec<u16> = text.encode_utf16().collect();
        let sliced = String::from_utf16(&utf16[hints[0].start..hints[0].end]).unwrap();
        assert_eq!(sliced, "alice_2026");
    }
}
