//! Lightweight readable-article extraction from HTML. No network here.

use crate::models::Block;

pub struct Extracted {
    pub title: String,
    pub body_text: String,
    pub blocks: Vec<Block>,
}

pub fn extract_article(html: &str, fallback_title: &str) -> Extracted {
    let title = find_title(html).unwrap_or_else(|| fallback_title.to_string());
    let focused = focus_html(html);
    let text = html_to_text(&focused);
    let blocks = crate::content::build_blocks(&text);
    Extracted {
        title,
        body_text: text,
        blocks,
    }
}

fn find_title(html: &str) -> Option<String> {
    if let Some(t) = meta_content(html, "og:title") {
        return Some(t);
    }
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let after = html[start..].find('>')? + start + 1;
    let end = lower[after..].find("</title>")? + after;
    let t = decode_entities(html[after..end].trim());
    if t.is_empty() { None } else { Some(t) }
}

fn meta_content(html: &str, prop: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let key = format!("property=\"{prop}\"");
    let key2 = format!("name=\"{prop}\"");
    let idx = lower.find(&key).or_else(|| lower.find(&key2))?;
    let slice = &html[idx..html.len().min(idx + 400)];
    let cidx = slice.to_ascii_lowercase().find("content=")?;
    let rest = slice[cidx + 8..].trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let end = rest[1..].find(quote)?;
    let t = decode_entities(rest[1..1 + end].trim());
    if t.is_empty() { None } else { Some(t) }
}

fn focus_html(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    for tag in ["<article", "<main"] {
        if let Some(start) = lower.find(tag) {
            let close = if tag == "<article" { "</article>" } else { "</main>" };
            if let Some(rel) = lower[start..].find(close) {
                return html[start..start + rel].to_string();
            }
        }
    }
    html.to_string()
}

fn html_to_text(html: &str) -> String {
    let mut out = String::new();
    let mut chars = html.chars().peekable();
    let mut in_tag = false;
    let mut tag = String::new();
    let mut skip = false;
    while let Some(c) = chars.next() {
        if c == '<' {
            in_tag = true;
            tag.clear();
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
                let t = tag.trim().to_ascii_lowercase();
                let name = t.split_whitespace().next().unwrap_or("");
                let closing = name.starts_with('/');
                let base = name.trim_start_matches('/');
                if matches!(base, "script" | "style" | "noscript" | "svg") {
                    skip = !closing && !t.ends_with('/');
                }
                if matches!(
                    base,
                    "p" | "div" | "br" | "h1" | "h2" | "h3" | "h4" | "li" | "tr" | "section" | "blockquote"
                ) {
                    if !out.ends_with('\n') {
                        out.push('\n');
                    }
                    if matches!(base, "p" | "h1" | "h2" | "h3" | "blockquote") && !out.ends_with("\n\n")
                    {
                        out.push('\n');
                    }
                }
                if base == "li" && !closing {
                    out.push_str("- ");
                }
                if matches!(base, "h1" | "h2" | "h3") && !closing {
                    out.push_str("## ");
                }
            } else {
                tag.push(c);
            }
            continue;
        }
        if skip {
            continue;
        }
        out.push(c);
    }
    let decoded = decode_entities(&out);
    let mut cleaned = String::new();
    for line in decoded.lines() {
        let t = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if t.is_empty() {
            if !cleaned.ends_with("\n\n") {
                cleaned.push('\n');
            }
        } else {
            cleaned.push_str(&t);
            cleaned.push('\n');
        }
    }
    cleaned.trim().to_string()
}

fn decode_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_article_text() {
        let html = r#"<html><head><title>Hello</title><script>evil()</script></head>
        <body><article><h1>Hello</h1><p>First paragraph.</p><p>Second paragraph.</p></article></body></html>"#;
        let ex = extract_article(html, "fallback");
        assert_eq!(ex.title, "Hello");
        assert!(ex.body_text.contains("First paragraph."));
        assert!(!ex.body_text.contains("evil"));
    }
}
