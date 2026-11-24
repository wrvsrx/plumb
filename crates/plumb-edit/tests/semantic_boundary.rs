//! plumb-edit is marker-opaque: official markers and declaration concepts
//! belong to plumb-authoring (editing contract, semantic authoring boundary).

const SOURCES: &[(&str, &str)] = &[
    ("lib.rs", include_str!("../src/lib.rs")),
    ("children.rs", include_str!("../src/children.rs")),
];

/// Non-test source: everything before the first `#[cfg(test)]` module.
fn production(source: &str) -> &str {
    source
        .find("#[cfg(test)]")
        .map_or(source, |index| &source[..index])
}

#[test]
fn production_code_has_no_official_marker_literals() {
    let forbidden = [
        "\"@\"", "\"+\"", "\"=\"", "\"-\"", "\"#\"", "\"|\"", "\"()\"",
    ];
    for (name, source) in SOURCES {
        for (number, line) in production(source).lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for literal in forbidden {
                assert!(
                    !code.contains(literal),
                    "{name}:{} uses official marker {literal}: {line}",
                    number + 1
                );
            }
        }
    }
}

#[test]
fn production_code_has_no_declaration_concepts() {
    let forbidden = [
        "declaration", "Declaration", "attribute", "Attribute", "facet", "property",
        "section", "heading", "title",
    ];
    for (name, source) in SOURCES {
        for (number, line) in production(source).lines().enumerate() {
            let code = line.split("//").next().unwrap_or_default();
            for word in forbidden {
                assert!(
                    !code.contains(word),
                    "{name}:{} names semantic concept {word:?}: {line}",
                    number + 1
                );
            }
        }
    }
}
