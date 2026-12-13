use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkdownEditMode {
    LiveEdit,
    Source,
    SplitPreview,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockKind {
    Heading,
    Paragraph,
    TaskListItem { checked: bool },
    ListItem,
    CodeBlock,
    BlockQuote,
    Table,
    HorizontalRule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceBlock {
    pub kind: BlockKind,
    pub byte_range: Range<usize>,
    pub start_line: usize,
    pub end_line: usize,
    /// For `TaskListItem`, exact byte range of `[ ]` or `[x]` / `[X]`.
    pub checkbox_range: Option<Range<usize>>,
}

/// Parses top-level Markdown blocks with exact byte offsets into the source text
/// so any rendered block can be mapped back to its underlying `Buffer` range.
pub fn parse_source_blocks(source: &str) -> Vec<SourceBlock> {
    let mut blocks = Vec::new();
    let mut lines: Vec<(usize, usize, &str)> = Vec::new();
    let mut offset = 0usize;
    for seg in source.split_inclusive('\n') {
        lines.push((offset, offset + seg.len(), seg));
        offset += seg.len();
    }
    if offset < source.len() {
        lines.push((offset, source.len(), &source[offset..]));
    }

    let mut i = 0;
    while i < lines.len() {
        let (start_byte, end_byte, raw_line) = lines[i];
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // Fenced code block
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let fence = if trimmed.starts_with("```") { "```" } else { "~~~" };
            let start_line = i;
            let mut end_line = i;
            let mut j = i + 1;
            while j < lines.len() {
                end_line = j;
                if lines[j].2.trim().starts_with(fence) {
                    break;
                }
                j += 1;
            }
            blocks.push(SourceBlock {
                kind: BlockKind::CodeBlock,
                byte_range: start_byte..lines[end_line].1,
                start_line,
                end_line,
                checkbox_range: None,
            });
            i = end_line + 1;
            continue;
        }

        // Heading
        if trimmed.starts_with('#') {
            blocks.push(SourceBlock {
                kind: BlockKind::Heading,
                byte_range: start_byte..end_byte,
                start_line: i,
                end_line: i,
                checkbox_range: None,
            });
            i += 1;
            continue;
        }

        // Horizontal rule
        if is_horizontal_rule(trimmed) {
            blocks.push(SourceBlock {
                kind: BlockKind::HorizontalRule,
                byte_range: start_byte..end_byte,
                start_line: i,
                end_line: i,
                checkbox_range: None,
            });
            i += 1;
            continue;
        }

        // Task list item (- [ ] / - [x] / * [ ] / + [X])
        if let Some((checked, cb_range)) = find_task_checkbox(raw_line, start_byte) {
            blocks.push(SourceBlock {
                kind: BlockKind::TaskListItem { checked },
                byte_range: start_byte..end_byte,
                start_line: i,
                end_line: i,
                checkbox_range: Some(cb_range),
            });
            i += 1;
            continue;
        }

        // Regular list item
        if is_list_item(trimmed) {
            blocks.push(SourceBlock {
                kind: BlockKind::ListItem,
                byte_range: start_byte..end_byte,
                start_line: i,
                end_line: i,
                checkbox_range: None,
            });
            i += 1;
            continue;
        }

        // Blockquote
        if trimmed.starts_with('>') {
            let start_line = i;
            let mut end_line = i;
            while end_line + 1 < lines.len() && lines[end_line + 1].2.trim().starts_with('>') {
                end_line += 1;
            }
            blocks.push(SourceBlock {
                kind: BlockKind::BlockQuote,
                byte_range: start_byte..lines[end_line].1,
                start_line,
                end_line,
                checkbox_range: None,
            });
            i = end_line + 1;
            continue;
        }

        // Markdown table
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            let start_line = i;
            let mut end_line = i;
            while end_line + 1 < lines.len() {
                let next_t = lines[end_line + 1].2.trim();
                if next_t.starts_with('|') {
                    end_line += 1;
                } else {
                    break;
                }
            }
            blocks.push(SourceBlock {
                kind: BlockKind::Table,
                byte_range: start_byte..lines[end_line].1,
                start_line,
                end_line,
                checkbox_range: None,
            });
            i = end_line + 1;
            continue;
        }

        // Paragraph (contiguous non-blank, non-special lines)
        let start_line = i;
        let mut end_line = i;
        while end_line + 1 < lines.len() {
            let next_t = lines[end_line + 1].2.trim();
            if next_t.is_empty()
                || next_t.starts_with('#')
                || next_t.starts_with("```")
                || next_t.starts_with("~~~")
                || next_t.starts_with('>')
                || is_list_item(next_t)
                || is_horizontal_rule(next_t)
                || (next_t.starts_with('|') && next_t.ends_with('|'))
            {
                break;
            }
            end_line += 1;
        }
        blocks.push(SourceBlock {
            kind: BlockKind::Paragraph,
            byte_range: start_byte..lines[end_line].1,
            start_line,
            end_line,
            checkbox_range: None,
        });
        i = end_line + 1;
    }

    blocks
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let chars: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    chars.len() >= 3
        && (chars.iter().all(|&c| c == '-')
            || chars.iter().all(|&c| c == '*')
            || chars.iter().all(|&c| c == '_'))
}

fn is_list_item(trimmed: &str) -> bool {
    trimmed.starts_with("- ")
        || trimmed.starts_with("* ")
        || trimmed.starts_with("+ ")
        || trimmed
            .split_once(". ")
            .is_some_and(|(num, _)| !num.is_empty() && num.chars().all(|c| c.is_ascii_digit()))
}

fn find_task_checkbox(raw_line: &str, line_start_byte: usize) -> Option<(bool, Range<usize>)> {
    let indent_len = raw_line.len() - raw_line.trim_start().len();
    let rest = &raw_line[indent_len..];
    let marker_len = if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
        2
    } else {
        return None;
    };
    let after_marker = &rest[marker_len..];
    if after_marker.starts_with("[ ]") {
        let cb_start = line_start_byte + indent_len + marker_len;
        Some((false, cb_start..cb_start + 3))
    } else if after_marker.starts_with("[x]") || after_marker.starts_with("[X]") {
        let cb_start = line_start_byte + indent_len + marker_len;
        Some((true, cb_start..cb_start + 3))
    } else {
        None
    }
}

/// Computes the exact `(Range<usize>, &'static str)` atomic edit to toggle a checkbox in `Buffer`.
pub fn checkbox_toggle_edit(block: &SourceBlock) -> Option<(Range<usize>, &'static str)> {
    match (block.kind, &block.checkbox_range) {
        (BlockKind::TaskListItem { checked }, Some(range)) => {
            let replacement = if checked { "[ ]" } else { "[x]" };
            Some((range.clone(), replacement))
        }
        _ => None,
    }
}

/// Formats a Markdown pipe table with aligned columns.
pub fn format_markdown_table(table_source: &str) -> String {
    let rows: Vec<Vec<String>> = table_source
        .lines()
        .map(|line| {
            let trimmed = line.trim().trim_matches('|');
            trimmed
                .split('|')
                .map(|cell| cell.trim().to_string())
                .collect::<Vec<_>>()
        })
        .filter(|row| !row.is_empty())
        .collect();

    if rows.is_empty() {
        return table_source.to_string();
    }

    let col_count = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let mut widths = vec![3usize; col_count];
    for (row_idx, row) in rows.iter().enumerate() {
        if row_idx == 1 && row.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':')) {
            continue;
        }
        for (col_idx, cell) in row.iter().enumerate() {
            widths[col_idx] = widths[col_idx].max(cell.chars().count());
        }
    }

    let mut out = String::new();
    for (row_idx, row) in rows.iter().enumerate() {
        out.push('|');
        for col_idx in 0..col_count {
            let cell = row.get(col_idx).map(|s| s.as_str()).unwrap_or("");
            let width = widths[col_idx];
            if row_idx == 1 && cell.chars().all(|ch| ch == '-' || ch == ':') && !cell.is_empty() {
                out.push(' ');
                out.push_str(&"-".repeat(width));
                out.push_str(" |");
            } else {
                let pad = width.saturating_sub(cell.chars().count());
                out.push(' ');
                out.push_str(cell);
                out.push_str(&" ".repeat(pad));
                out.push_str(" |");
            }
        }
        out.push('\n');
    }
    out
}

/// Builds the destination file path and Markdown image link for clipboard image paste.
pub fn build_pasted_image_target(
    markdown_file: &Path,
    image_paste_dir: &str,
    timestamp_slug: &str,
) -> (PathBuf, String) {
    let dir_name = image_paste_dir.trim().trim_matches('/');
    let dir_name = if dir_name.is_empty() { "assets" } else { dir_name };
    let file_name = format!("image-{timestamp_slug}.png");
    let parent = markdown_file.parent().unwrap_or_else(|| Path::new("."));
    let abs_path = parent.join(dir_name).join(&file_name);
    let markdown_link = format!("![]({dir_name}/{file_name})");
    (abs_path, markdown_link)
}

/// Counts words (supporting both ASCII words and CJK characters) and estimates reading minutes.
pub fn word_count_and_reading_minutes(text: &str) -> (usize, usize) {
    let mut cjk = 0usize;
    let mut ascii_words = 0usize;
    let mut in_word = false;
    for ch in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
            in_word = false;
        } else if ch.is_alphanumeric() {
            if !in_word {
                ascii_words += 1;
                in_word = true;
            }
        } else {
            in_word = false;
        }
    }
    let total = cjk + ascii_words;
    let minutes = (total / 250).max(usize::from(total > 0));
    (total, minutes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_blocks_and_checkbox_toggle() {
        let md = "# Title\n\n- [ ] Todo one\n- [x] Done two\n\n```rust\nfn main() {}\n```\n";
        let blocks = parse_source_blocks(md);
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0].kind, BlockKind::Heading);
        assert_eq!(blocks[1].kind, BlockKind::TaskListItem { checked: false });
        assert_eq!(blocks[2].kind, BlockKind::TaskListItem { checked: true });
        assert_eq!(blocks[3].kind, BlockKind::CodeBlock);

        let (range, repl) = checkbox_toggle_edit(&blocks[1]).unwrap();
        assert_eq!(&md[range.clone()], "[ ]");
        assert_eq!(repl, "[x]");

        let (range2, repl2) = checkbox_toggle_edit(&blocks[2]).unwrap();
        assert_eq!(&md[range2.clone()], "[x]");
        assert_eq!(repl2, "[ ]");
    }

    #[test]
    fn test_format_markdown_table_and_image_paste() {
        let raw = "| a | longer |\n|---|---|\n| 1 | 2 |\n";
        let formatted = format_markdown_table(raw);
        assert_eq!(
            formatted,
            "| a   | longer |\n| --- | ------ |\n| 1   | 2      |\n"
        );

        let (path, link) = build_pasted_image_target(
            Path::new("/tmp/docs/readme.md"),
            "assets",
            "20261212-120000",
        );
        assert_eq!(path, PathBuf::from("/tmp/docs/assets/image-20261212-120000.png"));
        assert_eq!(link, "![](assets/image-20261212-120000.png)");
    }
}
