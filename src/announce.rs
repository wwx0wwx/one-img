//! 公告 HTML 消毒（sanitize-html 配置对等）：
//! 标签 p/strong/b/em/i/u/s/a/span/br；a[href,target,rel] span[style] p[style]；
//! scheme http/https；样式白名单（color/background-color/font-size/font-weight/text-align）；
//! a → rel="noopener noreferrer" target="_blank"。

use once_cell::sync::Lazy;
use regex::Regex;

static ALLOWED_TAGS: &[&str] = &["p", "strong", "b", "em", "i", "u", "s", "a", "span", "br"];

static STYLE_COLOR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:#[0-9a-fA-F]{3,8}|(?:rgb|rgba|hsl|hsla)\([0-9.,%\s]+\)|[a-zA-Z]{3,20})$")
        .unwrap()
});
static STYLE_FONT_SIZE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^\d{1,3}(?:\.\d{1,2})?(?:px|em|rem|%)$").unwrap());
static STYLE_FONT_WEIGHT: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:normal|bold|bolder|lighter|[1-9]00)$").unwrap());
static STYLE_TEXT_ALIGN: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"^(?:left|right|center|justify)$").unwrap());

fn allowed_style_value(prop: &str, value: &str) -> bool {
    match prop {
        "color" | "background-color" => STYLE_COLOR.is_match(value),
        "font-size" => STYLE_FONT_SIZE.is_match(value),
        "font-weight" => STYLE_FONT_WEIGHT.is_match(value),
        "text-align" => STYLE_TEXT_ALIGN.is_match(value),
        _ => false,
    }
}

/// 过滤 style 属性内容（sanitize-html allowedStyles：逐声明过滤后重组）。
fn filter_style(value: &str) -> String {
    let mut kept: Vec<String> = Vec::new();
    for decl in value.split(';') {
        let decl = decl.trim();
        if decl.is_empty() {
            continue;
        }
        if let Some(idx) = decl.find(':') {
            let prop = decl[..idx].trim().to_lowercase();
            let val = decl[idx + 1..].trim();
            if !val.is_empty() && allowed_style_value(&prop, val) {
                kept.push(format!("{}: {}", prop, val));
            }
        }
    }
    kept.join("; ")
}

pub fn sanitize_announcement_html(html: &str) -> String {
    use ammonia::Builder;
    use std::collections::HashMap;
    use std::collections::HashSet;

    let mut tag_attributes: HashMap<&str, HashSet<&str>> = HashMap::new();
    tag_attributes.insert("a", ["href", "target", "rel"].into_iter().collect());
    tag_attributes.insert("span", ["style"].into_iter().collect());
    tag_attributes.insert("p", ["style"].into_iter().collect());

    let mut builder = Builder::new();
    builder.tags(ALLOWED_TAGS.iter().copied().collect());
    builder.tag_attributes(tag_attributes);
    builder.url_schemes(["http", "https"].into_iter().collect());
    // 相对链接保留原样（allowedSchemes 只约束 href）
    builder.url_relative(ammonia::UrlRelative::PassThrough);
    // link_rel 由后处理统一注入（需同时带 target=_blank）
    builder.link_rel(None);
    builder.attribute_filter(|_element, attribute, value| {
        if attribute == "style" {
            let filtered = filter_style(value);
            if filtered.is_empty() {
                None
            } else {
                Some(std::borrow::Cow::Owned(filtered))
            }
        } else {
            Some(std::borrow::Cow::Borrowed(value))
        }
    });

    let cleaned = builder.clean(html).to_string();
    // transformTags：所有 <a> 注入 rel + target（含被剥除 href 的）
    inject_link_attrs(&cleaned)
}

fn inject_link_attrs(html: &str) -> String {
    static A_OPEN: Lazy<Regex> = Lazy::new(|| Regex::new(r"<a(\s|>)").unwrap());
    A_OPEN
        .replace_all(html, |caps: &regex::Captures| {
            let tail = &caps[1];
            format!("<a rel=\"noopener noreferrer\" target=\"_blank\"{}", tail)
        })
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_javascript_stripped() {
        let html = "<a href=javascript:alert(1)>a</a><a href=\"javascript:alert(1)\">b</a><p>ok <strong>x</strong></p><a href=\"https://ok.com\">c</a>";
        let out = sanitize_announcement_html(html);
        assert!(
            !out.contains("javascript:"),
            "javascript: 应被剥除: {}",
            out
        );
        assert!(out.contains("https://ok.com"), "正常链接保留: {}", out);
        assert!(out.contains("<strong>"), "安全标签保留: {}", out);
        assert!(out.contains("rel=\"noopener noreferrer\""));
        assert!(out.contains("target=\"_blank\""));
    }

    #[test]
    fn test_sanitize_removes_script_and_style_filter() {
        let out = sanitize_announcement_html("<script>alert(1)</script><p style=\"color: red; font-size: 99px; left: 0\">x</p><span style=\"background-color: rgb(1,2,3)\">y</span>");
        assert!(!out.contains("<script"));
        assert!(out.contains("color: red"));
        assert!(!out.contains("left: 0"), "非白名单样式属性应剥除: {}", out);
        assert!(
            out.contains("background-color: rgb(1,2,3)"),
            "保留原始值: {}",
            out
        );
    }

    #[test]
    fn test_sanitize_plain_text() {
        assert_eq!(sanitize_announcement_html("temporary"), "temporary");
        assert_eq!(sanitize_announcement_html(""), "");
    }
}
