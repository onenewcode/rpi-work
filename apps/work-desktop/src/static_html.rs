//! Native preview of the document body using the shared rich-text layout.

use html5ever::{parse_document, tendril::TendrilSink};
use markup5ever_rcdom::{Handle, NodeData, RcDom};
use work_viewmodel::conversation::markdown::{Element, MarkdownView, Node, safe_href};

pub(super) fn present(source: &str) -> MarkdownView {
    project(source, true)
}

pub(super) fn present_inspector(source: &str) -> Option<MarkdownView> {
    let view = project(source, false);
    view.nodes.iter().any(visible).then_some(view)
}

fn visible(node: &Node) -> bool {
    match node {
        Node::Text { text } => !text.trim().is_empty(),
        Node::Element { tag, children, .. } => *tag == Element::Hr || children.iter().any(visible),
        Node::Image { alt, .. } => !alt.trim().is_empty(),
        Node::CodeBlock { code, .. } => !code.trim().is_empty(),
        Node::Link { children, .. } => children.iter().any(visible),
        Node::Task { .. } => true,
    }
}

fn project(source: &str, allow_links: bool) -> MarkdownView {
    let document = parse_document(RcDom::default(), Default::default()).one(source);
    let mut remaining = 8_000;
    MarkdownView {
        nodes: nodes(&document.document, 0, &mut remaining, allow_links),
        copy_text: String::new(),
        plain: false,
    }
}

fn nodes(handle: &Handle, depth: usize, remaining: &mut usize, allow_links: bool) -> Vec<Node> {
    if depth > 48 || *remaining == 0 {
        return Vec::new();
    }
    *remaining -= 1;
    let children = |remaining: &mut usize| {
        handle
            .children
            .borrow()
            .iter()
            .flat_map(|child| nodes(child, depth + 1, remaining, allow_links))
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
                "a" if !allow_links => return children(remaining),
                "form" | "button" | "input" | "select" | "textarea" if !allow_links => {
                    return Vec::new();
                }
                "pre" if !allow_links => {
                    let mut code = String::new();
                    for child in handle.children.borrow().iter() {
                        code_text(child, depth + 1, remaining, &mut code);
                    }
                    Node::CodeBlock {
                        code,
                        language: "text".into(),
                        tokens: Vec::new(),
                    }
                }
                "a" => Node::Link {
                    href: attr("href").and_then(|href| safe_href(&href)),
                    children: children(remaining),
                },
                "img" => Node::Image {
                    alt: attr("alt").unwrap_or_default(),
                    href: None,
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
                        start: (kind == Element::Ol).then(|| {
                            attr("start")
                                .and_then(|value| value.trim().parse().ok())
                                .unwrap_or(1)
                        }),
                    }
                }
            };
            vec![node]
        }
        _ => Vec::new(),
    }
}

fn code_text(handle: &Handle, depth: usize, remaining: &mut usize, code: &mut String) {
    if depth > 48 || *remaining == 0 {
        return;
    }
    *remaining -= 1;
    match &handle.data {
        NodeData::Text { contents } => code.push_str(&contents.borrow()),
        NodeData::Element { name, .. } if name.ns.as_ref() == "http://www.w3.org/1999/xhtml" => {
            match name.local.as_ref() {
                "code" | "span" => {
                    for child in handle.children.borrow().iter() {
                        code_text(child, depth + 1, remaining, code);
                    }
                }
                "br" => code.push('\n'),
                _ => {}
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspector_projects_rich_content_without_browser_capabilities() {
        let source = r#"<h2>Checklist</h2><table><tr><td>Evidence</td></tr></table>
            <ol><li>Step one</li></ol><pre><code>first
 second</code><script>HiddenCode</script></pre>
            <script src="https://example.com/script">HiddenScript</script>
            <iframe src="file:///secret">HiddenFrame</iframe>
            <form action="https://example.com/submit"><button>HiddenButton</button></form>
            <a href="https://example.com/leave">Link label</a>
            <img src="https://example.com/image" alt="Image caption" onload="HiddenHandler()">"#;
        let view = present_inspector(source).unwrap();
        assert!(
            view.nodes.iter().any(
                |node| matches!(node, Node::CodeBlock { code, .. } if code == "first\n second")
            )
        );
        let rendered = serde_json::to_string(&view).unwrap();
        for visible in [
            "Checklist",
            "table",
            "Evidence",
            "Step one",
            "Link label",
            "Image caption",
        ] {
            assert!(rendered.contains(visible));
        }
        for hidden in ["Hidden", "https://", "file://", "\"kind\":\"link\""] {
            assert!(!rendered.contains(hidden));
        }
    }

    #[test]
    fn inspector_uses_fallback_when_projection_has_no_visible_content() {
        assert!(present_inspector(" \n<section><script>Hidden</script></section>").is_none());
    }

    #[test]
    fn ordered_lists_keep_default_and_explicit_start_numbers() {
        let source =
            "<ol><li>First</li></ol><ol start=\"4\"><li>Fourth</li></ol><ul><li>Bullet</li></ul>";
        for view in [present(source), present_inspector(source).unwrap()] {
            let lists: Vec<_> = view
                .nodes
                .iter()
                .filter_map(|node| match node {
                    Node::Element { tag, start, .. } => Some((*tag, *start)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                lists,
                [
                    (Element::Ol, Some(1)),
                    (Element::Ol, Some(4)),
                    (Element::Ul, None),
                ]
            );
        }
    }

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
