//! HTML mail: reading it as Markdown or plain text, cleaning it up to quote in a reply, and
//! scoring how well the major mail apps support a message's markup ([`compat`]).
//!
//! Nothing here fetches anything: images become their alt text and remote content is dropped.

pub mod compat;
mod dom;
mod render;
mod sanitize;

pub use sanitize::quotable;

/// `html` as `CommonMark` with GFM tables and strikethrough, to show. Styling is dropped; text is
/// escaped so nothing in it reads as Markdown. Only `http`, `https`, `mailto` and `tel` links
/// are kept.
#[must_use]
pub fn to_markdown(html: &str) -> String {
    render::markdown(&dom::parse(html))
}

/// Markdown, and where its text is in a color.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColoredMarkdown {
    pub markdown: String,
    /// Byte ranges of [`Self::markdown`] and their color, `#rrggbb`. They don't overlap.
    pub colors: Vec<(std::ops::Range<usize>, String)>,
}

/// [`to_markdown`] for a preview of what's being written, such as a signature.
///
/// Images sent with the message (`src="cid:…"`) stay images, `![alt](cid:…)`, for a viewer
/// that has them, and text keeps a `#rgb` or `#rrggbb` color (from `style` or `<font color>`).
/// Other images are still their alt text.
#[must_use]
pub fn to_preview_markdown(html: &str) -> ColoredMarkdown {
    let (markdown, colors) = render::colored(&dom::parse_for_preview(html));
    ColoredMarkdown { markdown, colors }
}

/// `html` as plain text: what's sent alongside it for apps that don't show HTML.
#[must_use]
pub fn to_text(html: &str) -> String {
    render::text(&dom::parse(html))
}

/// `text` with `&`, `<`, `>` and quotes escaped, to put in HTML.
#[must_use]
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Plain `text` as HTML: a paragraph per blank-line-separated block, `<br>` within one.
#[must_use]
pub fn from_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .split("\n\n")
        .filter(|p| !p.trim().is_empty())
        .fold(String::new(), |mut html, p| {
            html.extend([
                "<p>",
                &escape(p.trim_matches('\n')).replace('\n', "<br>"),
                "</p>",
            ]);
            html
        })
}

/// `body`, an HTML fragment, as a whole document to send. A `body` that's already a whole
/// document is sent as written.
#[must_use]
pub fn document(body: &str) -> String {
    let start = body
        .trim_start()
        .get(..15)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if start.starts_with("<!doctype") || start.starts_with("<html") {
        return body.to_owned();
    }
    format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n</head>\n<body>\n{body}\n</body>\n</html>\n"
    )
}

/// The elements a visual editor shows as they are: text formatting, links, lists, quotes and
/// code. Anything else in a message would be lost by editing it visually.
const EDITABLE: &[&str] = &[
    "html",
    "head",
    "body",
    "p",
    "div",
    "br",
    "b",
    "strong",
    "i",
    "em",
    "u",
    "ins",
    "s",
    "del",
    "strike",
    "a",
    "code",
    "pre",
    "ul",
    "ol",
    "li",
    "blockquote",
    "span",
];

/// Whether `html` uses only what a visual editor keeps (see [`EDITABLE`]).
///
/// The only attributes are links' `href` and a `<span>`'s text color ([`is_text_color`])
/// outside code blocks, which the editor shows uncolored. Converting anything else to the editor drops
/// formatting.
#[must_use]
pub fn fits_editor(html: &str) -> bool {
    let is_code_block = |n: ego_tree::NodeRef<'_, scraper::Node>| {
        n.value().as_element().is_some_and(|e| e.name() == "pre")
    };
    let document = scraper::Html::parse_document(html);
    // The editor reads few character references, so a color spelled with one would be dropped.
    !styles_use_references(html)
        && document
            .tree
            .root()
            .descendants()
            .all(|node| match node.value() {
                scraper::Node::Element(e) => {
                    EDITABLE.contains(&e.name())
                        && e.attrs().all(|(name, value)| match (e.name(), name) {
                            ("a", "href") => true,
                            ("span", "style") => {
                                is_text_color(value)
                                    && !node.ancestors().any(is_code_block)
                                    && !node.descendants().any(is_code_block)
                            }
                            _ => false,
                        })
                }
                scraper::Node::Comment(_) | scraper::Node::ProcessingInstruction(_) => false,
                _ => true,
            })
}

/// Whether a `style` attribute in `html`, as written, has a character reference (`&…;`).
fn styles_use_references(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("style") {
        rest = rest.get(at + "style".len()..).unwrap_or_default();
        let Some(value) = rest.trim_start().strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value
                .get(1..)
                .and_then(|v| v.split(quote).next())
                .unwrap_or_default(),
            _ => value
                .split(|c: char| c.is_ascii_whitespace() || c == '>')
                .next()
                .unwrap_or_default(),
        };
        if value.contains('&') {
            return true;
        }
    }
    false
}

/// Whether `style` sets only the text's color, as `#rgb` or `#rrggbb`: what the visual editor
/// writes, and reads back without losing anything.
fn is_text_color(style: &str) -> bool {
    let declaration = style.trim().strip_suffix(';').unwrap_or(style).trim();
    let Some((property, value)) = declaration.split_once(':') else {
        return false;
    };
    let hex = value.trim().strip_prefix('#').unwrap_or_default();
    property.trim().eq_ignore_ascii_case("color")
        && matches!(hex.len(), 3 | 6)
        && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Elements that hold text without formatting it.
const PLAIN: &[&str] = &["html", "head", "body", "p", "div", "br", "span"];

/// Whether `html` is plain text: paragraphs and line breaks with no attributes, which say
/// nothing its text doesn't.
#[must_use]
pub fn is_plain(html: &str) -> bool {
    let document = scraper::Html::parse_document(html);
    document
        .tree
        .root()
        .descendants()
        .all(|node| match node.value() {
            scraper::Node::Element(e) => PLAIN.contains(&e.name()) && e.attrs().next().is_none(),
            scraper::Node::Comment(_) | scraper::Node::ProcessingInstruction(_) => false,
            _ => true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_becomes_escaped_paragraphs() {
        assert_eq!(
            from_text("Hi <you>,\nthere\n\n\nBye & thanks"),
            "<p>Hi &lt;you&gt;,<br>there</p><p>Bye &amp; thanks</p>"
        );
    }

    #[test]
    fn fragments_are_wrapped_once() {
        let doc = document("<p>x</p>");
        assert!(doc.starts_with("<!DOCTYPE html>"), "{doc}");
        assert!(doc.contains("<body>\n<p>x</p>\n</body>"), "{doc}");
        assert_eq!(document(&doc), doc);
    }

    #[test]
    fn plain_html_is_told_apart() {
        assert!(is_plain("<p>Ada<br>Lovelace</p><p>Analyst</p>"));
        assert!(!is_plain("<p><b>Ada</b></p>"), "bold");
        assert!(!is_plain("<p style='color:red'>Ada</p>"), "style");
        assert!(!is_plain("<p><img src='cid:logo'></p>"), "image");
    }

    /// The text of each colored range of a preview, and its color.
    fn colored(html: &str) -> (String, Vec<(String, String)>) {
        let preview = to_preview_markdown(html);
        let runs = preview
            .colors
            .iter()
            .map(|(range, color)| (preview.markdown[range.clone()].to_owned(), color.clone()))
            .collect();
        (preview.markdown, runs)
    }

    fn run(text: &str, color: &str) -> (String, String) {
        (text.to_owned(), color.to_owned())
    }

    #[test]
    fn a_preview_keeps_text_colors() {
        assert_eq!(
            colored("<p>qsdqsd</p><p><span style=\"color:#d93025\">qsd</span></p>"),
            ("qsdqsd\n\nqsd".to_owned(), vec![run("qsd", "#d93025")]),
            "what the editor writes"
        );
        assert_eq!(
            colored(
                "<p>a <span style='font-weight:bold; COLOR: #ABC'> b </span> \
                 <font color='#1a73e8'>c <span style='color:#d93025'>d</span> e</font></p>"
            ),
            (
                "a **b** c d e".to_owned(),
                vec![
                    run("**b**", "#aabbcc"),
                    run("c ", "#1a73e8"),
                    run("d", "#d93025"),
                    run(" e", "#1a73e8"),
                ]
            ),
            "spaces, nesting and <font>"
        );
        assert_eq!(
            colored("<p><b><span style='color:#d93025'>bold red </span></b>x</p>"),
            (
                "**bold red** x".to_owned(),
                vec![run("bold red", "#d93025")]
            ),
            "emphasis around a color still reads"
        );
        assert_eq!(
            colored(
                "<ul><li><span style='color:#188038'>- 1. item</span></li></ul><blockquote><p><span style='color:#9334e6'>2. q</span></p></blockquote>"
            ),
            (
                "- \\- 1. item\n\n> 2\\. q".to_owned(),
                vec![run("\\- 1. item", "#188038"), run("2\\. q", "#9334e6")]
            ),
            "line starts are still escaped, in lists and quotes"
        );
        assert_eq!(
            colored("<p>1<span style='color:#d93025'>2</span>. Street</p>"),
            ("12\\. Street".to_owned(), vec![run("2", "#d93025")]),
            "a color among the digits"
        );
        assert_eq!(
            to_preview_markdown("<p><a href='https://x.test/&#xfdd0;'>x</a> y</p>").markdown,
            "[x](<https://x.test/%EF%B7%90>) y",
            "a link can't pass for a color"
        );
        assert_eq!(
            to_preview_markdown("<p>a<a href='https://x.test/&#xfdd0;'> </a>b</p>").markdown,
            "a[https://x.test/](<https://x.test/%EF%B7%90>)b",
            "nor can a link shown as its address"
        );
        assert_eq!(
            colored(
                "<p><b style='color:#d93025'>Ada</b> <a href='https://x.test' style='color:#188038'>\
                 site</a> <code style='color:#1a73e8'>x</code></p>"
            ),
            (
                "**Ada** [site](<https://x.test>) `x`".to_owned(),
                vec![
                    run("**Ada**", "#d93025"),
                    run("[site](<https://x.test>)", "#188038"),
                    run("`x`", "#1a73e8"),
                ]
            ),
            "a color on an element read for something else"
        );
        assert_eq!(
            colored(
                "<p><span style='color:red'>a</span><span style='background-color:#d93025'>b</span></p>"
            ),
            ("ab".to_owned(), Vec::new()),
            "only hex text colors"
        );
        assert_eq!(
            colored("<p><span style='color:#123 !important; color:#456'>a</span></p>").1,
            vec![run("a", "#112233")],
            "an important color wins"
        );
        assert_eq!(
            to_markdown("<p><span style='color:#d93025'>a</span></p>"),
            "a",
            "the reader drops colors"
        );
        assert_eq!(
            colored("<p>a\u{fdd0}d93025b&#xfdd1;c</p>"),
            ("ad93025bc".to_owned(), Vec::new()),
            "text can't pass for a color"
        );
    }

    #[test]
    fn a_preview_keeps_the_colors_of_blocks() {
        for (html, markdown, text) in [
            (
                "<blockquote style='color:#9334e6'><p>Ada</p></blockquote>",
                "> Ada",
                "Ada",
            ),
            (
                "<ul style='color:#9334e6'><li>Ada</li></ul>",
                "- Ada",
                "Ada",
            ),
            (
                "<ul><li style='color:#9334e6'>Ada</li></ul>",
                "- Ada",
                "Ada",
            ),
            (
                "<table><tr><td style='color:#9334e6'>Ada</td></tr></table>",
                "Ada",
                "Ada",
            ),
            (
                "<table style='color:#9334e6'><tr><th>A</th></tr><tr><td>Ada</td></tr></table>",
                "| A |\n| --- |\n| Ada |",
                "A",
            ),
            ("<h1 style='color:#9334e6'>Ada</h1>", "# Ada", "Ada"),
            (
                "<table style='color:#d93025'><tbody><tr style='color:#9334e6'><td>Ada</td></tr></tbody></table>",
                "Ada",
                "Ada",
            ),
            (
                "<table><thead style='color:#9334e6'><tr><th>A</th></tr></thead><tr><td>Ada</td></tr></table>",
                "| A |\n| --- |\n| Ada |",
                "A",
            ),
        ] {
            let (shown, runs) = colored(html);
            assert_eq!(shown, markdown, "{html}");
            assert_eq!(runs.first(), Some(&run(text, "#9334e6")), "{html}");
        }
        assert_eq!(
            colored(
                "<table><tr style='color:#9334e6'><td style='color:#188038'>Ada</td></tr></table>"
            )
            .1,
            vec![run("Ada", "#188038")],
            "a cell's own color wins"
        );
    }

    #[test]
    fn cid_images_can_be_kept_for_a_preview() {
        let html = "<p><b>Ada</b></p><p><img src='cid:logo@x' alt='Logo [new]'>\
                    <img src='https://track.test/p.gif' alt='Pixel'></p>";
        assert_eq!(
            to_preview_markdown(html),
            ColoredMarkdown {
                markdown: "**Ada**\n\n![Logo \\[new\\]](<cid:logo@x>)\\[Pixel\\]".to_owned(),
                colors: Vec::new(),
            }
        );
        assert_eq!(
            to_markdown(html),
            "**Ada**\n\n\\[Logo \\[new\\]\\]\\[Pixel\\]",
            "the reader still shows alt text"
        );
        assert_eq!(to_text(html), "Ada\n\n[Logo [new]][Pixel]");
    }

    #[test]
    fn simple_formatting_fits_the_editor() {
        assert!(fits_editor(
            "<p><b>Hi</b> <a href='https://x.test'>x</a></p><ul><li>a</li></ul>"
        ));
        assert!(!fits_editor("<p style='color:red'>x</p>"), "style");
        assert!(!fits_editor("<p><span class='x'>x</span></p>"), "class");
        assert!(!fits_editor("<table><tr><td>x</td></tr></table>"), "table");
        assert!(!fits_editor("<!-- x --><p>x</p>"), "comment");
    }

    #[test]
    fn text_color_fits_the_editor() {
        for style in ["color:#d93025", " COLOR : #ABC ; ", "color: #1a73e8;"] {
            assert!(
                fits_editor(&format!("<p>a <span style='{style}'>b</span></p>")),
                "{style}"
            );
        }
        for style in [
            "color:red",
            "color:rgb(1,2,3)",
            "color:#d93025cc",
            "color:#d93025;font-weight:bold",
            "background-color:#d93025",
            "background:#d93025",
            "font-size:20px",
            "color:#xyz",
            "color:",
        ] {
            assert!(
                !fits_editor(&format!("<p><span style='{style}'>b</span></p>")),
                "{style}"
            );
        }
        assert!(!fits_editor("<p style='color:#d93025'>x</p>"), "only spans");
        assert!(!fits_editor("<font color='#d93025'>x</font>"), "font");
        for html in [
            "<pre><span style='color:#d93025'>x</span></pre>",
            "<pre><code><span style='color:#d93025'>x</span></code></pre>",
            "<span style='color:#d93025'><pre>x</pre></span>",
        ] {
            assert!(!fits_editor(html), "a code block shows no color: {html}");
        }
        for html in [
            "<p><span style='color:#d93025'><code>x</code></span></p>",
            "<p><code><span style='color:#d93025'>x</span></code></p>",
        ] {
            assert!(fits_editor(html), "inline code keeps its color: {html}");
        }
        assert!(
            !fits_editor("<p><span style='color:&num;d93025'>x</span></p>"),
            "a character reference"
        );
        assert!(
            !fits_editor(
                "<p><span style='color:#d93025'>a</span><span style=\"color:&#35;d93025\">b</span>\
                 <span style=color:&num;d93025>c</span></p>"
            ),
            "beside one written out"
        );
        assert!(
            fits_editor("<p>Tom &amp; Jerry <span style='color:#d93025'>x &lt; y</span></p>"),
            "a reference in text"
        );
    }
}
