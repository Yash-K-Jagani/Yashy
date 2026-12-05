mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}

/// Strip fenced blocks, then return the inline-code spans of what is left.
///
/// A grammar page names the vocabulary in backticks, so the test reads the
/// code spans rather than the prose: a word mentioned in a sentence is
/// discussion, a word in backticks is a claim.
fn inline_code(markdown: &str) -> Vec<String> {
    let mut spans = Vec::new();
    let mut fenced = false;
    for line in markdown.lines() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut rest = line;
        while let Some(start) = rest.find('`') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('`') else {
                break;
            };
            spans.push(after[..end].to_string());
            rest = &after[end + 1..];
        }
    }
    spans
}

/// The grammar page and the reference harness both live here; a spelling the
/// lexer reserves must be named in backticks on the grammar page.
#[test]
fn every_reserved_spelling_is_named_below() {
    let page = root().join("docs").join("reference").join("grammar.md");
    let markdown = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    let named = inline_code(&markdown);

    let grammar = yashy_lexer::grammar::model();
    for spelling in grammar
        .keywords
        .iter()
        .chain(grammar.types.iter())
        .chain(grammar.operators.iter())
        .chain(grammar.delimiters.iter())
        .chain(grammar.docs.iter())
        .chain(grammar.literals.iter())
    {
        assert!(
            named.iter().any(|span| span == spelling),
            "the grammar page must name `{spelling}` in backticks"
        );
    }
    for (start, end) in &grammar.comments {
        assert!(
            named.iter().any(|span| span == start),
            "the grammar page must name the comment opener `{start}` in backticks"
        );
        if !end.is_empty() {
            assert!(
                named.iter().any(|span| span == end),
                "the grammar page must name the comment closer `{end}` in backticks"
            );
        }
    }
}

/// A grammar section's `yashy` block must be the program its corpus names, so
/// the samples are checked by the suite that runs the programs rather than
/// rotting as prose.
#[test]
fn every_grammar_sample_is_the_program_its_corpus_names() {
    let page = root().join("docs").join("reference").join("grammar.md");
    let markdown = std::fs::read_to_string(&page)
        .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
    let base = page.parent().expect("the page has a parent");

    let mut sections: Vec<(String, String)> = Vec::new();
    for line in markdown.lines() {
        match line.strip_prefix("## ") {
            Some(title) => sections.push((title.to_string(), String::new())),
            None => {
                if let Some((_, body)) = sections.last_mut() {
                    body.push_str(line);
                    body.push('\n');
                }
            }
        }
    }

    let yashyc = common::yashyc();
    let work = common::work_dir("reference-grammar");
    let mut sampled = 0;
    for (title, body) in sections {
        let Some(open) = body.find("```yashy") else {
            continue;
        };
        // The fence's own line ends at the next newline, whatever the page's
        // line endings are.
        let Some(head) = body[open..].find('\n') else {
            panic!("section `{title}` opens a yashy block that never ends");
        };
        let after = &body[open + head + 1..];
        let Some(close) = after.find("```") else {
            panic!("section `{title}` opens a yashy block it never closes");
        };
        let source = &after[..close];
        let rest = &after[close + 3..];

        // The section's corpus is the first `.ya` link after its sample; the
        // other links name the parser module and the error page.
        let mut corpus = None;
        let mut scan = rest;
        while let Some(start) = scan.find("](") {
            let tail = &scan[start + 2..];
            let Some(end) = tail.find(')') else { break };
            let target = &tail[..end];
            scan = &tail[end + 1..];
            if target.ends_with(".ya") {
                corpus = Some(target.to_string());
                break;
            }
        }
        let corpus =
            corpus.unwrap_or_else(|| panic!("section `{title}` has a sample and no `.ya` corpus"));
        let program = base.join(&corpus);
        let pinned = std::fs::read_to_string(&program)
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", program.display()));
        // The page is LF; a checkout of the program may be CRLF. Compare text,
        // not the line ending git chose for this machine.
        assert_eq!(
            source.trim().replace("\r\n", "\n"),
            pinned.trim().replace("\r\n", "\n"),
            "the sample in section `{title}` is not {}",
            program.display()
        );

        let file = work.join(format!("{sampled}.ya"));
        std::fs::write(&file, source).expect("the sample must be writable");
        let output = Command::new(yashyc)
            .arg("check")
            .arg(&file)
            .output()
            .expect("the yashyc CLI must be runnable");
        assert!(
            output.status.success(),
            "the sample in section `{title}` must check:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        sampled += 1;
    }
    assert!(sampled > 0, "the grammar page must hold samples");
}

/// A reference page that names a diagnostic must name one that exists, so a
/// code cannot be renamed in the compiler and left stale on a normative page.
#[test]
fn every_code_named_in_the_reference_has_a_page() {
    let reference = root().join("docs").join("reference");
    let errors = root().join("docs").join("errors");
    let mut pages: Vec<PathBuf> = std::fs::read_dir(&reference)
        .expect("docs/reference must be readable")
        .map(|entry| entry.expect("a reference entry must be readable").path())
        .filter(|path| path.extension().and_then(|value| value.to_str()) == Some("md"))
        .collect();
    pages.sort();

    let mut named = 0;
    for page in pages {
        let text = std::fs::read_to_string(&page)
            .unwrap_or_else(|error| panic!("{} must be readable: {error}", page.display()));
        let bytes = text.as_bytes();
        let mut at = 0;
        while at + 5 <= bytes.len() {
            if bytes[at] == b'E' && bytes[at + 1..at + 5].iter().all(u8::is_ascii_digit) {
                let code = std::str::from_utf8(&bytes[at..at + 5]).expect("a code is ASCII");
                let target = errors.join(format!("{code}.md"));
                assert!(
                    target.is_file(),
                    "{} names {code} but {} does not exist",
                    page.display(),
                    target.display()
                );
                named += 1;
                at += 5;
            } else {
                at += 1;
            }
        }
    }
    assert!(
        named > 0,
        "the reference must name at least one diagnostic code"
    );
}
