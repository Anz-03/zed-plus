use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictBlock {
    pub full_range: Range<usize>,
    pub start_line: usize,
    pub end_line: usize,
    pub ours_label: String,
    pub theirs_label: String,
    pub ours_text: String,
    pub base_text: Option<String>,
    pub theirs_text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictResolution {
    Unresolved,
    Current,
    Incoming,
    BothCurrentFirst,
    BothIncomingFirst,
}

pub fn has_conflict_markers(source: &str) -> bool {
    source.lines().any(|line| line.starts_with("<<<<<<<"))
}

pub fn parse_conflicts(source: &str) -> Vec<ConflictBlock> {
    let mut blocks = Vec::new();
    let mut line_starts = Vec::new();
    let mut offset = 0usize;
    for segment in source.split_inclusive('\n') {
        line_starts.push((offset, offset + segment.len(), segment));
        offset += segment.len();
    }
    if offset < source.len() {
        line_starts.push((offset, source.len(), &source[offset..]));
    }

    let mut i = 0;
    while i < line_starts.len() {
        let (start_byte, _, line) = line_starts[i];
        if let Some(rest) = line.strip_prefix("<<<<<<<") {
            let ours_label = rest.trim().to_string();
            let start_line = i;
            let mut ours_end_line = None;
            let mut base_start_line = None;
            let mut sep_line = None;
            let mut end_line = None;

            let mut j = i + 1;
            while j < line_starts.len() {
                let l = line_starts[j].2;
                if l.starts_with("|||||||") && sep_line.is_none() {
                    ours_end_line = Some(j);
                    base_start_line = Some(j + 1);
                } else if l.starts_with("=======") && sep_line.is_none() {
                    if ours_end_line.is_none() {
                        ours_end_line = Some(j);
                    }
                    sep_line = Some(j);
                } else if l.starts_with(">>>>>>>") && sep_line.is_some() {
                    end_line = Some(j);
                    break;
                }
                j += 1;
            }

            if let (Some(ours_end), Some(sep), Some(end)) = (ours_end_line, sep_line, end_line) {
                let ours_start_byte = line_starts[i].1;
                let ours_end_byte = line_starts[ours_end].0;
                let ours_text = source[ours_start_byte..ours_end_byte].to_string();

                let base_text = base_start_line.map(|bs| {
                    let bs_byte = line_starts[bs.min(sep)].0;
                    let be_byte = line_starts[sep].0;
                    source[bs_byte..be_byte].to_string()
                });

                let theirs_start_byte = line_starts[sep].1;
                let theirs_end_byte = line_starts[end].0;
                let theirs_text = source[theirs_start_byte..theirs_end_byte].to_string();
                let theirs_label = line_starts[end]
                    .2
                    .strip_prefix(">>>>>>>")
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let full_end_byte = line_starts[end].1;

                blocks.push(ConflictBlock {
                    full_range: start_byte..full_end_byte,
                    start_line,
                    end_line: end,
                    ours_label,
                    theirs_label,
                    ours_text,
                    base_text,
                    theirs_text,
                });
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }

    blocks
}

pub fn resolve_conflict_text(block: &ConflictBlock, resolution: ConflictResolution) -> String {
    match resolution {
        ConflictResolution::Unresolved => String::new(),
        ConflictResolution::Current => block.ours_text.clone(),
        ConflictResolution::Incoming => block.theirs_text.clone(),
        ConflictResolution::BothCurrentFirst => {
            format!("{}{}", block.ours_text, block.theirs_text)
        }
        ConflictResolution::BothIncomingFirst => {
            format!("{}{}", block.theirs_text, block.ours_text)
        }
    }
}

pub fn reconstruct_ours_and_theirs(source: &str) -> (String, String) {
    let blocks = parse_conflicts(source);
    if blocks.is_empty() {
        return (source.to_string(), source.to_string());
    }
    let mut ours = String::with_capacity(source.len());
    let mut theirs = String::with_capacity(source.len());
    let mut cursor = 0;
    for block in &blocks {
        ours.push_str(&source[cursor..block.full_range.start]);
        theirs.push_str(&source[cursor..block.full_range.start]);
        ours.push_str(&block.ours_text);
        theirs.push_str(&block.theirs_text);
        cursor = block.full_range.end;
    }
    ours.push_str(&source[cursor..]);
    theirs.push_str(&source[cursor..]);
    (ours, theirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_standard_and_diff3_conflicts() {
        let content = "line1\n<<<<<<< HEAD\nours_a\n=======\ntheirs_a\n>>>>>>> feature\nmid\n<<<<<<< HEAD\nours_b\n||||||| base\nbase_b\n=======\ntheirs_b\n>>>>>>> feature\nend\n";
        assert!(has_conflict_markers(content));
        let blocks = parse_conflicts(content);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].ours_label, "HEAD");
        assert_eq!(blocks[0].theirs_label, "feature");
        assert_eq!(blocks[0].ours_text, "ours_a\n");
        assert_eq!(blocks[0].base_text, None);
        assert_eq!(blocks[0].theirs_text, "theirs_a\n");

        assert_eq!(blocks[1].ours_text, "ours_b\n");
        assert_eq!(blocks[1].base_text.as_deref(), Some("base_b\n"));
        assert_eq!(blocks[1].theirs_text, "theirs_b\n");

        assert_eq!(
            resolve_conflict_text(&blocks[0], ConflictResolution::BothCurrentFirst),
            "ours_a\ntheirs_a\n"
        );
        let (ours, theirs) = reconstruct_ours_and_theirs(content);
        assert_eq!(ours, "line1\nours_a\nmid\nours_b\nend\n");
        assert_eq!(theirs, "line1\ntheirs_a\nmid\ntheirs_b\nend\n");
    }
}
