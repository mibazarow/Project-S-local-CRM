// Plain text / HTML writers: md and txt keep the Markdown as-is (with an
// optional title prefix); html renders the parsed blocks into real HTML
// elements with a small stylesheet, so a requested font family and alignment
// are applied as CSS instead of the whole Markdown being escaped into <pre>.
use super::markdown::Block;
use super::style::DocStyle;

pub(super) fn plain_with_title(title: Option<&str>, markdown: &str, as_markdown: bool) -> String {
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    match title {
        Some(t) if as_markdown => format!("# {t}\n\n{markdown}"),
        Some(t) => format!("{t}\n\n{markdown}"),
        None => markdown.to_string(),
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn render_blocks(blocks: &[Block], out: &mut String) {
    for block in blocks {
        match block {
            Block::Heading(level, text) => {
                out.push_str(&format!("<h{level}>{}</h{level}>\n", html_escape(text)));
            }
            Block::Paragraph(text) => {
                out.push_str(&format!("<p>{}</p>\n", html_escape(text)));
            }
            Block::Bullets(items) => {
                out.push_str("<ul>\n");
                for item in items {
                    out.push_str(&format!("<li>{}</li>\n", html_escape(item)));
                }
                out.push_str("</ul>\n");
            }
            Block::Numbered(items) => {
                out.push_str("<ol>\n");
                for item in items {
                    out.push_str(&format!("<li>{}</li>\n", html_escape(item)));
                }
                out.push_str("</ol>\n");
            }
            Block::Code(lines) => {
                out.push_str(&format!(
                    "<pre><code>{}</code></pre>\n",
                    html_escape(&lines.join("\n"))
                ));
            }
            Block::Table(rows) => {
                if rows.is_empty() {
                    continue;
                }
                out.push_str("<table>\n");
                for (ri, row) in rows.iter().enumerate() {
                    let (open, close, tag) = if ri == 0 {
                        ("<thead>\n<tr>", "</tr>\n</thead>\n", "th")
                    } else {
                        if ri == 1 {
                            out.push_str("<tbody>\n");
                        }
                        ("<tr>", "</tr>\n", "td")
                    };
                    out.push_str(open);
                    for cell in row {
                        out.push_str(&format!("<{tag}>{}</{tag}>", html_escape(cell)));
                    }
                    out.push_str(close);
                }
                if rows.len() > 1 {
                    out.push_str("</tbody>\n");
                }
                out.push_str("</table>\n");
            }
        }
    }
}

pub(super) fn html_page(title: Option<&str>, blocks: &[Block], style: &DocStyle) -> String {
    let t = title.map(str::trim).filter(|t| !t.is_empty());
    let family = match style.font.as_deref() {
        Some(font) => format!("\"{}\", sans-serif", font.replace('"', "")),
        None => "-apple-system, BlinkMacSystemFont, \"Segoe UI\", Arial, sans-serif".to_string(),
    };
    let size = style.font_size.map(|pt| format!("font-size:{pt}pt;")).unwrap_or_default();
    let align = style
        .alignment
        .map(|a| format!("text-align:{};", a.css()))
        .unwrap_or_default();
    let leading = style
        .line_spacing
        .map(|l| format!("line-height:{l};"))
        .unwrap_or_else(|| "line-height:1.45;".to_string());
    let header_fill = style
        .table_header_fill
        .as_deref()
        .map(|hex| format!("background:#{hex};"))
        .unwrap_or_default();
    let header_weight = if style.table_header_bold {
        "font-weight:700;"
    } else {
        ""
    };
    let table_size = style
        .table_font_size
        .map(|pt| format!("th,td{{font-size:{pt}pt;}}"))
        .unwrap_or_default();
    let mut body = String::new();
    if let Some(title) = t {
        body.push_str(&format!("<h1>{}</h1>\n", html_escape(title)));
    }
    render_blocks(blocks, &mut body);
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title}</title>\n<style>\nbody{{font-family:{family};{size}{align}{leading}margin:40px auto;max-width:800px;color:#1d1d1f;}}\nh1,h2,h3{{line-height:1.25;}}\npre{{background:#f4f4f6;padding:10px 12px;border-radius:6px;overflow:auto;font-family:\"SF Mono\",Menlo,Consolas,monospace;}}\ntable{{border-collapse:collapse;}}\nth,td{{border:1px solid #8e8e93;padding:4px 8px;text-align:left;}}\nth{{{header_fill}{header_weight}}}\n{table_size}\n</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        title = html_escape(t.unwrap_or("Document")),
    )
}
