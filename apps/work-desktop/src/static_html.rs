//! Native preview of the document body using the shared rich-text layout.

use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use work_viewmodel::conversation::markdown::{Element, MarkdownView, Node, safe_href};

pub(super) fn present(source: &str) -> MarkdownView {
    let document = parse_document(RcDom::default(), Default::default()).one(source);
    let mut remaining = 8_000;
    MarkdownView {
        nodes: nodes(&document.document, 0, &mut remaining),
        copy_text: String::new(),
        plain: false,
    }
}

fn nodes(handle: &Handle, depth: usize, remaining: &mut usize) -> Vec<Node> {
    if depth > 48 || *remaining == 0 {
        return Vec::new();
    }
    *remaining -= 1;
    let children = |remaining: &mut usize| {
        handle
            .children
            .borrow()
            .iter()
            .flat_map(|child| nodes(child, depth + 1, remaining))
            .collect::<Vec<_>>()
    };
    match &handle.data {
        NodeData::Document => children(remaining),
        NodeData::Text { contents } => {
            let text = contents.borrow();
            // Collapse HTML layout whitespace inside text nodes while retaining inline gaps.
            let mut normalized = String::new();
            let mut whitespace = false;
            for ch in text.chars() {
                if ch.is_ascii_whitespace() {
                    if !whitespace {
                        normalized.push(' ');
                    }
                    whitespace = true;
                } else {
                    normalized.push(ch);
                    whitespace = false;
                }
            }
            vec![Node::Text { text: normalized }]
        }
        NodeData::Element { name, attrs, .. }
            if name.ns.as_ref() == "http://www.w3.org/1999/xhtml" =>
        {
            let tag = name.local.as_ref();
            let attr = |name: &str| {
                attrs
                    .borrow()
                    .iter()
                    .find(|attr| attr.name.local.as_ref() == name)
                    .map(|attr| attr.value.to_string())
            };
            let node = match tag {
                "head" | "script" | "style" | "template" | "iframe" | "object" | "embed"
                | "noscript" => return Vec::new(),
                "a" => Node::Link {
                    href: attr("href").and_then(|href| safe_href(&href)),
                    children: children(remaining),
                },
                "img" => Node::Image {
                    alt: attr("alt").unwrap_or_default(),
                },
                _ => {
                    let kind = match tag {
                        "body" | "html" => return children(remaining),
                        "div" | "section" | "article" | "main" | "header" | "footer" | "nav"
                        | "aside" | "figure" => Element::Div,
                        "p" | "figcaption" => Element::P,
                        "h1" => Element::H1,
                        "h2" => Element::H2,
                        "h3" => Element::H3,
                        "h4" => Element::H4,
                        "h5" => Element::H5,
                        "h6" => Element::H6,
                        "blockquote" => Element::Blockquote,
                        "ul" => Element::Ul,
                        "ol" => Element::Ol,
                        "li" => Element::Li,
                        "em" | "i" => Element::Em,
                        "b" | "strong" => Element::Strong,
                        "s" | "del" => Element::Del,
                        "pre" | "code" => Element::Code,
                        "br" => Element::Br,
                        "hr" => Element::Hr,
                        "table" => Element::Table,
                        "thead" => Element::Thead,
                        "tbody" => Element::Tbody,
                        "tr" => Element::Tr,
                        "th" => Element::Th,
                        "td" => Element::Td,
                        _ => Element::Span,
                    };
                    Node::Element {
                        tag: kind,
                        children: children(remaining),
                        start: None,
                    }
                }
            };
            vec![node]
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_keeps_formatted_body_and_http_links() {
        let source = r#"<head><title>InvisibleTitle</title></head><h1>Hello</h1>
            <script>InvisibleScript</script><iframe>InvisibleFrame</iframe>
            <a href="file:///secret">Unsafe link</a><a href="https://example.com">Safe link</a>
            <img src="file:///secret.png" alt="Sample">"#;
        let rendered = serde_json::to_string(&present(source)).unwrap();
        for visible in ["Hello", "h1", "Sample", "https://example.com/"] {
            assert!(rendered.contains(visible));
        }
        for hidden in [
            "InvisibleTitle",
            "InvisibleScript",
            "InvisibleFrame",
            "file://",
        ] {
            assert!(!rendered.contains(hidden));
        }
    }
}
