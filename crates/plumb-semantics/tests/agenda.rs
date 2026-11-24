use plumb_semantics::analyze_document;
use plumb_syntax::parse;

#[test]
fn category_is_owner_local_and_preserves_invalid_declarations() {
    let source = "`+ task\n`= event-category project\n`- Phone\n `@ phone\n `= event-category relax\n`- Child task\n `+ task\n `= event-category {phd misc}\n`- Invalid\n `@ invalid\n `= event-category\n  `+ relax\n`- Duplicate\n `@ duplicate\n `= event-category work\n `= event-category relax\n`- Missing\n `@ missing\n";
    let parsed = parse(source);
    let output = analyze_document(parsed.valid_syntax().unwrap());
    let tasks = &output.tasks().tasks;
    assert_eq!(
        tasks
            .get(0)
            .unwrap()
            .category
            .values
            .first()
            .map(String::as_str),
        Some("project")
    );
    assert_eq!(
        tasks
            .get(1)
            .unwrap()
            .category
            .values
            .first()
            .map(String::as_str),
        Some("phd misc")
    );
    let anchors = output.anchors();
    assert_eq!(
        anchors
            .get(0)
            .unwrap()
            .category
            .values
            .first()
            .map(String::as_str),
        Some("relax")
    );
    assert!(anchors.get(0).unwrap().item);
    assert!(anchors.get(1).unwrap().category.invalid);
    assert!(anchors.get(2).unwrap().category.invalid);
    assert_eq!(anchors.get(2).unwrap().category.declarations.len(), 2);
    assert!(anchors.get(3).unwrap().category.values.is_empty());
}

#[test]
fn item_category_inherits_document_and_parent_item() {
    let source = "`= event-category work\n`- Parent\n `@ parent\n `= event-category work\n `- Child\n  `@ child\n `- Override\n  `@ override\n  `= event-category personal\n  `- Grandchild\n   `@ grandchild\n`- Sibling\n `@ sibling\n `= event-category work\n";
    let output = analyze_document(parse(source).valid_syntax().unwrap());
    assert_eq!(output.document_category().values, vec!["work"]);
    let categories = output
        .anchors()
        .iter()
        .filter(|anchor| anchor.item)
        .map(|anchor| anchor.category.values.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        categories,
        vec![
            vec!["work".to_string()],
            vec!["work".to_string()],
            vec!["personal".to_string()],
            vec!["personal".to_string()],
            vec!["work".to_string()],
        ]
    );
}

#[test]
fn accounting_links_only_include_direct_title_members() {
    let source = "`- 2026-09-22T10:00:00Z--11:00 `->{#a} `->\"#b\" `*{see `->{#c}}\n `+ event\n `= event-category override\n\n Reference `->{#d}\n";
    let parsed = parse(source);
    let output = analyze_document(parsed.valid_syntax().unwrap());
    let event = output.events().events.get(0).unwrap();
    assert_eq!(
        event.category.values.first().map(String::as_str),
        Some("override")
    );
    assert_eq!(
        event
            .accounting_links
            .iter()
            .map(|r| &source[r.clone()])
            .collect::<Vec<_>>(),
        ["`->{#a}", "`->\"#b\""]
    );
}

#[test]
fn category_accepts_plain_grouping_and_literal_spelling_but_not_rich_values() {
    for spelling in ["{phd misc}", "`\"phd misc\""] {
        let source = format!("`- Work\n `+ task\n `= event-category {spelling}\n");
        let parsed = parse(&source);
        let output = analyze_document(parsed.valid_syntax().unwrap());
        let category = output.tasks().tasks.get(0).unwrap().category;
        assert!(!category.invalid, "{spelling}");
        assert_eq!(
            category.values.first().map(String::as_str),
            Some("phd misc")
        );
    }
    let parsed = parse("`- Work\n `+ task\n `= event-category `!{work}\n");
    assert!(
        analyze_document(parsed.valid_syntax().unwrap())
            .tasks()
            .tasks
            .get(0)
            .unwrap()
            .category
            .invalid
    );
}

#[test]
fn category_list_preserves_multiword_values_and_deduplicates() {
    let parsed =
        parse("`- Work\n `+ task\n `= event-category\n  `- phd misc\n  `- others\n  `- phd misc\n");
    let output = analyze_document(parsed.valid_syntax().unwrap());
    let category = output.tasks().tasks.get(0).unwrap().category;
    assert!(!category.invalid);
    assert_eq!(category.values, ["phd misc", "others"]);
    for tail in ["", "  `-\n", "  `- work\n\n   nested\n", "  `+ work\n"] {
        let parsed = parse(&format!("`- Work\n `+ task\n `= event-category\n{tail}"));
        assert!(
            analyze_document(parsed.valid_syntax().unwrap())
                .tasks()
                .tasks
                .get(0)
                .unwrap()
                .category
                .invalid
        );
    }
}

#[test]
fn category_remains_generic_metadata_and_event_category_is_document_local() {
    let parsed = parse("`= category topic\n`= event-category {phd misc}\n\n`- Item\n `@ item\n `= category unrelated\n");
    let output = analyze_document(parsed.valid_syntax().unwrap());
    assert_eq!(output.document_category().values, ["phd misc"]);
    assert!(output.anchors().get(0).unwrap().category.values.is_empty());
}

#[test]
fn classification_inline_elements_and_multiline_items_share_values() {
    for spelling in [
        "{phd misc} daily daily",
        "\n `- phd misc\n `- daily\n `- daily",
        "\n `- {phd misc}\n `- daily",
    ] {
        let source = format!("`= event-category {spelling}\n`= tags {spelling}\n");
        let parsed = parse(&source);
        let output = analyze_document(parsed.valid_syntax().unwrap());
        assert_eq!(output.document_category().values, ["phd misc", "daily"]);
        assert_eq!(output.metadata().tags.values, ["phd misc", "daily"]);
    }
    let parsed = parse("`= event-category phd misc\n`= tags phd misc\n");
    let output = analyze_document(parsed.valid_syntax().unwrap());
    assert_eq!(output.document_category().values, ["phd", "misc"]);
    assert_eq!(output.metadata().tags.values, ["phd", "misc"]);
}

#[test]
fn classification_completion_replaces_current_inline_value_only() {
    for key in ["tags", "event-category"] {
        for (tail, expected, prefix) in [
            ("first ph|d last", "phd", "ph"),
            ("first {phd mi|sc} last", "{phd misc}", "phd mi"),
            ("first | last", "", ""),
        ] {
            let source = format!("`= {key} {tail}");
            let offset = source.find('|').unwrap();
            let source = source.replace('|', "");
            let parsed = parse(&source);
            let (replace, query) = if key == "tags" {
                let c = plumb_semantics::tag_completion_context(&parsed, offset).unwrap();
                (c.replace, c.query)
            } else {
                let c =
                    plumb_semantics::event_category_completion_context(&parsed, offset).unwrap();
                (c.replace, c.query)
            };
            assert_eq!(&source[replace], expected);
            assert_eq!(query, prefix);
        }
    }
}

/// Standard semantics 1.1: items are body `-`, `.` and `#` owners; table rows
/// and cells are structural parts even when spelled with `-`.
#[test]
fn anchors_mark_items_but_not_table_parts() {
    let source = "`- Bullet\n `@ bullet\n\n`. Ordered\n `@ ordered\n\n`# Section\n `@ section\n\n`|\n `-\n  `@ row\n\n  `- Cell\n   `@ cell\n\n`note Generic\n `@ generic\n";
    let parsed = plumb_syntax::parse(source);
    assert!(parsed.is_valid(), "{:?}", parsed.diagnostics);
    let output = plumb_semantics::analyze_document(parsed.valid_syntax().unwrap());
    let flags = output
        .anchors()
        .iter()
        .map(|anchor| (anchor.id.value.clone(), anchor.item))
        .collect::<Vec<_>>();
    assert_eq!(
        flags,
        [
            ("bullet".to_string(), true),
            ("ordered".to_string(), true),
            ("section".to_string(), true),
            ("row".to_string(), false),
            ("cell".to_string(), false),
            ("generic".to_string(), false),
        ]
    );
}

/// Standard semantics 1.1 and 10: a `#` section is an item and can be a task.
#[test]
fn section_items_become_item_tasks() {
    let source = "`# Plan\n `+ task\n\n Body\n";
    let parsed = plumb_syntax::parse(source);
    let output = plumb_semantics::analyze_document(parsed.valid_syntax().unwrap());
    let tasks = &output.tasks().tasks;
    assert_eq!(tasks.len(), 1);
    let task = tasks.get(0).unwrap();
    assert_eq!(task.owner, plumb_semantics::TaskOwner::Item);
    assert_eq!(task.title, "Plan");
}
