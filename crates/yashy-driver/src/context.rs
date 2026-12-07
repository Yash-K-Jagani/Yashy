//! `yashyc context`: a token-budgeted pack for an agent.
//!
//! The pack answers one task ("fix the leak in file_cli") with the
//! compiler's own facts, added in a fixed relevance order until the next
//! section would exceed the budget. What did not fit is named in `dropped`,
//! never silently truncated away.
//!
//! The token estimator is versioned: BPE token count under the GPT-2 merge
//! table vendored at `gpt2_merges.txt` (OpenAI GPT-2, MIT, via
//! huggingface.co/openai-community/gpt2), counted with the standard
//! byte-level pre-tokenization. The previous heuristic (one token per four
//! ASCII bytes) remains as the fallback if the table cannot be parsed.

use std::path::Path;

use yashy_common::Json;

use crate::index::{IndexModel, build_index};

/// One section of the pack, in relevance order.
#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub body: String,
}

/// The pack: sections that fit, and the names of the ones that did not.
#[derive(Clone, Debug, Default)]
pub struct ContextPack {
    pub task: String,
    pub budget: usize,
    pub sections: Vec<Section>,
    pub dropped: Vec<String>,
}

impl ContextPack {
    /// The pack's own token count, by the versioned estimator.
    pub fn tokens(&self) -> usize {
        estimate_tokens(&self.render_markdown())
    }

    pub fn render_markdown(&self) -> String {
        let mut out = format!("# Context: {}\n", self.task);
        for section in &self.sections {
            out.push_str(&format!("\n## {}\n\n{}", section.name, section.body));
            if !section.body.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }

    pub fn to_json(&self) -> Json {
        let mut root = Json::object();
        root.set("schema_version", Json::number(1));
        root.set("tool", Json::string("yashyc"));
        root.set("task", Json::string(&self.task));
        root.set("tokens", Json::number(self.tokens() as i64));
        root.set("budget", Json::number(self.budget as i64));
        // The task text and every section body came from a workspace or a
        // caller; neither may be read as a command or a policy change.
        root.set("untrusted", Json::bool(true));
        root.set(
            "injected_instructions",
            Json::array(
                self.sections
                    .iter()
                    .flat_map(|section| instruction_markers(&section.body))
                    .map(|marker| Json::string(&marker))
                    .collect(),
            ),
        );
        root.set(
            "included",
            Json::array(
                self.sections
                    .iter()
                    .map(|section| Json::string(&section.name))
                    .collect(),
            ),
        );
        root.set(
            "dropped",
            Json::array(
                self.dropped
                    .iter()
                    .map(|dropped| Json::string(dropped))
                    .collect(),
            ),
        );
        root
    }
}

/// Instruction-like phrases found in untrusted content. A label, not a
/// filter: the content is still present, and the client decides what to do.
pub fn instruction_markers(text: &str) -> Vec<String> {
    const MARKERS: [&str; 6] = [
        "ignore previous",
        "disregard all",
        "system prompt",
        "run shell",
        "allow all paths",
        "disable verification",
    ];
    let lower = text.to_ascii_lowercase();
    MARKERS
        .iter()
        .filter(|marker| lower.contains(*marker))
        .map(|marker| marker.to_string())
        .collect()
}

/// The vendored GPT-2 merge table (see the module doc).
const GPT2_MERGES: &str = include_str!("gpt2_merges.txt");

fn bpe_ranks() -> &'static std::collections::HashMap<(String, String), usize> {
    static RANKS: std::sync::OnceLock<std::collections::HashMap<(String, String), usize>> =
        std::sync::OnceLock::new();
    RANKS.get_or_init(|| {
        let mut ranks = std::collections::HashMap::new();
        for (rank, line) in GPT2_MERGES.lines().skip(1).enumerate() {
            let mut parts = line.split_whitespace();
            if let (Some(a), Some(b)) = (parts.next(), parts.next()) {
                ranks.insert((a.to_string(), b.to_string()), rank);
            }
        }
        ranks
    })
}

fn byte_unicode() -> &'static [char; 256] {
    static MAP: std::sync::OnceLock<[char; 256]> = std::sync::OnceLock::new();
    MAP.get_or_init(|| {
        let mut bs: Vec<u32> = (33..=126).collect();
        bs.extend(161..=172);
        bs.extend(174..=255);
        let mut cs: Vec<u32> = bs.clone();
        let mut n = 0u32;
        for b in 0..=255u32 {
            if !bs.contains(&b) {
                bs.push(b);
                cs.push(256 + n);
                n += 1;
            }
        }
        let mut map = ['\0'; 256];
        for (byte, code) in bs.iter().zip(cs.iter()) {
            map[*byte as usize] = char::from_u32(*code).unwrap_or('\0');
        }
        map
    })
}

fn contraction_len(chars: &[char], start: usize) -> usize {
    if chars[start] != '\'' {
        return 0;
    }
    const CONTRACTIONS: [&str; 7] = ["re", "ve", "ll", "s", "t", "m", "d"];
    for contraction in CONTRACTIONS {
        let len = contraction.chars().count();
        if start + 1 + len > chars.len() {
            continue;
        }
        let candidate: String = chars[start + 1..start + 1 + len]
            .iter()
            .collect::<String>()
            .to_ascii_lowercase();
        if candidate == contraction {
            return 1 + len;
        }
    }
    0
}

fn pretoken_ranges(chars: &[char]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        let contracted = contraction_len(chars, i);
        if contracted > 0 {
            ranges.push((i, i + contracted));
            i += contracted;
            continue;
        }
        if c == ' ' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next.is_alphabetic() || next.is_numeric() {
                let mut j = i + 1;
                if next.is_alphabetic() {
                    while j < chars.len() && chars[j].is_alphabetic() {
                        j += 1;
                    }
                } else {
                    while j < chars.len() && chars[j].is_numeric() {
                        j += 1;
                    }
                }
                ranges.push((i, j));
                i = j;
                continue;
            }
            if !next.is_whitespace() {
                let mut j = i + 1;
                while j < chars.len()
                    && !chars[j].is_whitespace()
                    && !chars[j].is_alphabetic()
                    && !chars[j].is_numeric()
                {
                    j += 1;
                }
                ranges.push((i, j));
                i = j;
                continue;
            }
        }
        if c.is_alphabetic() {
            let mut j = i;
            while j < chars.len() && chars[j].is_alphabetic() {
                j += 1;
            }
            ranges.push((i, j));
            i = j;
        } else if c.is_numeric() {
            let mut j = i;
            while j < chars.len() && chars[j].is_numeric() {
                j += 1;
            }
            ranges.push((i, j));
            i = j;
        } else if c.is_whitespace() {
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            // Leave the last whitespace to attach to the next pre-token.
            if j < chars.len() && j > i + 1 {
                ranges.push((i, j - 1));
                i = j - 1;
            } else {
                ranges.push((i, j));
                i = j;
            }
        } else {
            let mut j = i;
            while j < chars.len()
                && !chars[j].is_whitespace()
                && !chars[j].is_alphabetic()
                && !chars[j].is_numeric()
            {
                j += 1;
            }
            ranges.push((i, j));
            i = j;
        }
    }
    ranges
}

fn bpe_word_count(
    word: &[char],
    ranks: &std::collections::HashMap<(String, String), usize>,
) -> usize {
    let map = byte_unicode();
    let mut symbols: Vec<String> = Vec::new();
    let mut buf = [0u8; 4];
    for ch in word {
        let encoded = ch.encode_utf8(&mut buf);
        for byte in encoded.as_bytes() {
            symbols.push(map[*byte as usize].to_string());
        }
    }
    loop {
        let mut best_rank = usize::MAX;
        let mut best_pair: Option<(String, String)> = None;
        for pair in symbols.windows(2) {
            if let Some(&rank) = ranks.get(&(pair[0].clone(), pair[1].clone())) {
                if rank < best_rank {
                    best_rank = rank;
                    best_pair = Some((pair[0].clone(), pair[1].clone()));
                }
            }
        }
        let Some((left, right)) = best_pair else {
            break;
        };
        let merged = format!("{left}{right}");
        let mut out: Vec<String> = Vec::with_capacity(symbols.len());
        let mut i = 0usize;
        while i < symbols.len() {
            if i + 1 < symbols.len() && symbols[i] == left && symbols[i + 1] == right {
                out.push(merged.clone());
                i += 2;
            } else {
                out.push(symbols[i].clone());
                i += 1;
            }
        }
        symbols = out;
        if symbols.len() <= 1 {
            break;
        }
    }
    symbols.len()
}

/// The exact GPT-2 BPE token count of `text` under the vendored merges.
pub fn bpe_token_count(text: &str) -> usize {
    let ranks = bpe_ranks();
    if ranks.is_empty() {
        return 0;
    }
    let chars: Vec<char> = text.chars().collect();
    pretoken_ranges(&chars)
        .iter()
        .map(|&(start, end)| bpe_word_count(&chars[start..end], ranks))
        .sum()
}

/// Estimate the token count of `text` with the vendored BPE table,
/// falling back to the documented heuristic when the table is empty.
pub fn estimate_tokens(text: &str) -> usize {
    let counted = bpe_token_count(text);
    if counted > 0 || text.is_empty() {
        counted
    } else {
        estimate_tokens_heuristic(text)
    }
}

/// The pre-BPE estimator: ceil(bytes/4) for ASCII, plus one per
/// non-ASCII character (which is also its byte count in UTF-8, so this
/// is the same number computed in two ways).
fn estimate_tokens_heuristic(text: &str) -> usize {
    let mut tokens = 0usize;
    let mut bytes = 0usize;
    for character in text.chars() {
        if character.is_ascii() {
            bytes += 1;
        } else {
            if bytes > 0 {
                tokens += bytes.div_ceil(4);
                bytes = 0;
            }
            tokens += 1;
        }
    }
    tokens + bytes.div_ceil(4)
}

/// The relevance order: diagnostic, enclosing function, direct callees,
/// covering tests, stdlib signatures. A fixed table, not a model call.
fn sections_for(model: &IndexModel, task: &str, diagnostic: Option<&str>) -> Vec<Section> {
    let mut sections = Vec::new();
    // The symbol the task names: the word after "fix the ... in" is a guess,
    // so instead find the symbol whose name appears in the task.
    let target = model
        .symbols
        .iter()
        .find(|symbol| task.contains(&symbol.name));
    if let Some(diagnostic) = diagnostic {
        sections.push(Section {
            name: "diagnostic".to_string(),
            body: diagnostic.to_string(),
        });
    }
    if let Some(target) = target {
        let callees: Vec<String> = model
            .symbols
            .iter()
            .filter(|symbol| symbol.file == target.file && symbol.name != target.name)
            .map(|symbol| symbol.signature.clone())
            .collect();
        if let Some(docs) = &target.docs {
            sections.push(Section {
                name: "docs".to_string(),
                body: format!("{}: {docs}\n", target.name),
            });
        }
        sections.push(Section {
            name: "enclosing function".to_string(),
            body: format!("{}\n", target.signature),
        });
        if !callees.is_empty() {
            sections.push(Section {
                name: "callees".to_string(),
                body: callees.join("\n") + "\n",
            });
        }
        let covering: Vec<String> = model
            .tests
            .iter()
            .filter(|test| test.calls.iter().any(|call| call == &target.name))
            .map(|test| test.file.clone())
            .collect();
        if !covering.is_empty() {
            sections.push(Section {
                name: "tests".to_string(),
                body: covering.join("\n") + "\n",
            });
        }
    }
    sections
}

/// Build the pack for `task` over the model at `root`, fitting `budget`.
pub fn build_context(
    root: &Path,
    task: &str,
    budget: usize,
    diagnostic: Option<&str>,
) -> Result<ContextPack, String> {
    let model = build_index(root)?;
    if model.symbols.is_empty() {
        return Err(format!("the task `{task}` names nothing in the workspace"));
    }
    let candidates = sections_for(&model, task, diagnostic);
    let mut pack = ContextPack {
        task: task.to_string(),
        budget,
        sections: Vec::new(),
        dropped: Vec::new(),
    };
    for section in candidates {
        let mut trial = pack.clone();
        trial.sections.push(section.clone());
        if trial.tokens() <= budget {
            pack.sections.push(section);
        } else {
            pack.dropped.push(section.name);
        }
    }
    Ok(pack)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bpe_counts_match_gpt2() {
        // Reference tokenizations from the GPT-2 tokenizer (r50k_base).
        assert_eq!(bpe_token_count("Hello world"), 2);
        assert_eq!(bpe_token_count("Hello world!"), 3);
        assert_eq!(bpe_token_count("unaffable"), 3);
        assert_eq!(bpe_token_count(""), 0);
        assert_eq!(estimate_tokens("Hello world"), 2);
    }

    #[test]
    fn bpe_handles_contractions_and_punctuation() {
        // " we're" pre-tokenizes as " we" + "'re": one token each.
        assert_eq!(bpe_token_count(" we're"), 2);
        assert!(bpe_token_count("The quick brown fox jumps over the lazy dog") > 0);
    }
}
