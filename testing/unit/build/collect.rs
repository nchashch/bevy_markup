use super::*;

/// A form submits only with a non-blank `data-on-submit`; a `<button>`
/// submits unless its type is `button` or `reset` (any case; a missing or
/// misspelt type submits, as HTML's enumerated default).
#[test]
fn forms_and_buttons_that_submit() {
    let form = |tag: &str, name: Option<&str>| {
        let mut element = HtmlElement {
            tag: tag.to_owned(),
            ..HtmlElement::default()
        };
        if let Some(name) = name {
            element
                .dataset
                .insert("on-submit".to_owned(), name.to_owned());
        }
        element
    };
    assert!(form_submits(&form("form", Some("send"))));
    assert!(!form_submits(&form("form", Some("  "))));
    assert!(!form_submits(&form("form", None)));
    assert!(!form_submits(&form("div", Some("send"))));
    for (html, submits) in [
        ("<button>Go</button>", true),
        ("<button type=\"submit\">Go</button>", true),
        ("<button type=\"sbumit\">Go</button>", true),
        ("<button type=\"button\">Go</button>", false),
        ("<button type=\"BUTTON\">Go</button>", false),
        ("<button type=\"Reset\">Go</button>", false),
    ] {
        let dom = tl::parse(html, tl::ParserOptions::default()).unwrap();
        let tag = dom.nodes()[0].as_tag().unwrap();
        assert_eq!(button_submits(tag), submits, "{html}");
    }
}
