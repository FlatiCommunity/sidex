use serde::Deserialize;
use sidex_text::search::{find_matches, find_next_match, find_previous_match, replace_matches};
use sidex_text::{
    lsp_position_to_position, position_to_lsp_position, Buffer, FindMatch, FindMatchesOptions,
    Position, Range, Utf16Position,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    text: String,
    pattern: String,
    #[serde(default)]
    regex: bool,
    separators: Option<String>,
    scope: Option<[u32; 4]>,
    cursor: Option<[u32; 2]>,
    mode: Option<String>,
    replacement: Option<String>,
    expected_text: Option<String>,
    expected: Option<Vec<Expected>>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
struct Expected {
    range: [u32; 4],
    groups: Vec<String>,
}

fn from_monaco(buffer: &Buffer, line: u32, column: u32) -> Position {
    lsp_position_to_position(
        &buffer.line_content((line - 1) as usize),
        Utf16Position::new(line - 1, column - 1),
    )
}

fn to_monaco(buffer: &Buffer, found: FindMatch) -> Expected {
    let point = |p: Position| {
        let utf16 = position_to_lsp_position(&buffer.line_content(p.line as usize), p);
        [utf16.line + 1, utf16.character + 1]
    };
    let [sl, sc] = point(found.range.start);
    let [el, ec] = point(found.range.end);
    Expected {
        range: [sl, sc, el, ec],
        groups: found.matches,
    }
}

#[test]
fn shared_monaco_search_contract() {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("fixtures/monaco-search.json")).unwrap();
    for case in cases {
        let mut buffer = Buffer::from_str(&case.text);
        let opts = FindMatchesOptions {
            search_string: case.pattern,
            is_regex: case.regex,
            word_separators: case.separators,
            capture_matches: true,
            search_scope: case.scope.map(|[sl, sc, el, ec]| {
                vec![Range::new(
                    from_monaco(&buffer, sl, sc),
                    from_monaco(&buffer, el, ec),
                )]
            }),
            ..Default::default()
        };
        let cursor = case
            .cursor
            .map(|[line, column]| from_monaco(&buffer, line, column));
        let found = match case.mode.as_deref() {
            Some("next") => find_next_match(&buffer, &opts, cursor.unwrap())
                .into_iter()
                .collect(),
            Some("previous") => find_previous_match(&buffer, &opts, cursor.unwrap())
                .into_iter()
                .collect(),
            Some("replace") => {
                let edits = replace_matches(&buffer, &opts, &case.replacement.unwrap());
                buffer.apply_edits(&edits);
                assert_eq!(buffer.text(), case.expected_text.unwrap(), "{}", case.name);
                continue;
            }
            _ => find_matches(&buffer, &opts),
        };
        let actual: Vec<_> = found.into_iter().map(|m| to_monaco(&buffer, m)).collect();
        assert_eq!(actual, case.expected.unwrap(), "{}", case.name);
    }
}
