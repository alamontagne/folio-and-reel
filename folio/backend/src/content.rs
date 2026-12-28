use crate::models::Block;
use regex::Regex;
use std::sync::LazyLock;

static RE_HEADING_NUM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\d{1,3}[.)]|[IVXLC]{1,6}[.)])\s+\S").unwrap());
static RE_MD_HEADING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#{1,6}\s+\S").unwrap());
static RE_LIST_ITEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([-*•‣]|\d{1,3}[.)])\s+").unwrap());
static RE_SPACES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[ \t\u{00a0}]+").unwrap());
static RE_SENTENCE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(.+?[.!?])(\s+|$)").unwrap());

pub fn count_words(s: &str) -> i64 {
    s.split_whitespace().count() as i64
}

pub fn split_paragraphs(body: &str) -> Vec<String> {
    let normalized = body.replace("\r\n", "\n");
    let mut out = Vec::new();
    for line in normalized.split('\n') {
        let collapsed = RE_SPACES.replace_all(line, " ");
        let trimmed = collapsed.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn is_heading(p: &str) -> bool {
    if count_words(p) > 12 || p.chars().count() > 90 {
        return false;
    }
    if let Some(last) = p.chars().last() {
        if ".!?,;:".contains(last) {
            return false;
        }
    } else {
        return false;
    }
    if RE_HEADING_NUM.is_match(p) {
        return true;
    }
    let words: Vec<&str> = p.split_whitespace().collect();
    if words.len() >= 2 && words.len() <= 8 {
        let caps = words
            .iter()
            .filter(|w| w.chars().next().is_some_and(|c| c.is_uppercase()))
            .count();
        return caps * 2 >= words.len() + 1;
    }
    false
}

pub fn build_blocks(body: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    for p in split_paragraphs(body) {
        if RE_MD_HEADING.is_match(&p) {
            let text = p.trim_start_matches('#').trim().to_string();
            blocks.push(Block {
                kind: "heading".to_string(),
                text,
                media_key: None,
                url: None,
                alt: None,
            });
        } else if RE_LIST_ITEM.is_match(&p) {
            let text = RE_LIST_ITEM.replace(&p, "").trim().to_string();
            blocks.push(Block {
                kind: "list_item".to_string(),
                text,
                media_key: None,
                url: None,
                alt: None,
            });
        } else if let Some(rest) = p.strip_prefix('>') {
            blocks.push(Block {
                kind: "quote".to_string(),
                text: rest.trim().to_string(),
                media_key: None,
                url: None,
                alt: None,
            });
        } else if is_heading(&p) {
            blocks.push(Block {
                kind: "heading".to_string(),
                text: p,
                media_key: None,
                url: None,
                alt: None,
            });
        } else {
            blocks.push(Block {
                kind: "paragraph".to_string(),
                text: p,
                media_key: None,
                url: None,
                alt: None,
            });
        }
    }
    blocks
}

fn sentences(text: &str) -> Vec<String> {
    let joined = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    let mut idx = 0;
    for cap in RE_SENTENCE.captures_iter(&joined) {
        if let (Some(full), Some(s)) = (cap.get(0), cap.get(1)) {
            out.push(s.as_str().trim().to_string());
            idx = full.end();
        }
    }
    if idx < joined.len() {
        let rest = joined[idx..].trim();
        if !rest.is_empty() {
            out.push(rest.to_string());
        }
    }
    out
}

pub fn short_summary(blocks: &[Block], max_words: i64) -> String {
    let mut parts = Vec::new();
    let mut acc_words = 0;
    for b in blocks {
        if b.kind == "heading" || b.text.is_empty() {
            continue;
        }
        acc_words += count_words(&b.text);
        parts.push(b.text.as_str());
        if acc_words > max_words * 2 {
            break;
        }
    }
    let sents = sentences(&parts.join(" "));
    let mut picked = Vec::new();
    let mut words = 0;
    for s in sents {
        let w = count_words(&s);
        if picked.len() >= 2 && (picked.len() >= 3 || words + w > max_words) {
            break;
        }
        if !picked.is_empty() && words + w > max_words + 15 {
            break;
        }
        picked.push(s);
        words += w;
    }
    let out = picked.join(" ");
    if count_words(&out) > max_words + 15 {
        let truncated: Vec<&str> = out.split_whitespace().take(max_words as usize).collect();
        return format!("{}…", truncated.join(" "));
    }
    out
}

pub fn preview(blocks: &[Block], max_chars: usize) -> String {
    let mut parts = Vec::new();
    let mut approx_len = 0;
    for b in blocks {
        if !b.text.is_empty() {
            approx_len += b.text.len() + 1;
            parts.push(b.text.as_str());
        }
        if approx_len >= max_chars {
            break;
        }
    }
    let joined = parts.join(" ");
    let s = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = s.chars().collect();
    if chars.len() > max_chars {
        let cut: String = chars[..max_chars].iter().collect();
        let cut = if let Some(i) = cut.rfind(' ') {
            if cut[..i].chars().count() > max_chars / 2 {
                &cut[..i]
            } else {
                &cut
            }
        } else {
            &cut
        };
        let trimmed = cut.trim_end_matches(|c| matches!(c, ' ' | ',' | ';' | ':'));
        return format!("{trimmed}…");
    }
    s
}

pub fn fallback_title(blocks: &[Block]) -> String {
    for b in blocks {
        if b.text.is_empty() {
            continue;
        }
        let ss = sentences(&b.text);
        let t = ss.first().map(|s| s.as_str()).unwrap_or(b.text.as_str());
        let chars: Vec<char> = t.chars().collect();
        if chars.len() > 90 {
            let cut: String = chars[..90].iter().collect();
            let cut = if let Some(i) = cut.rfind(' ') {
                if cut[..i].chars().count() > 40 {
                    &cut[..i]
                } else {
                    &cut
                }
            } else {
                &cut
            };
            let trimmed = cut.trim_end_matches(|c| matches!(c, ' ' | ',' | ';' | ':' | '.'));
            return format!("{trimmed}…");
        }
        return t.to_string();
    }
    "Untitled".to_string()
}
