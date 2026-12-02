//! One word rule ready to match. A rule's two sides are kept as the file says them (`kicku`, `"$"`, `~ \d+ x`);
//! this reads them: plain words, number slots, quoted exact text or a pattern.

use std::collections::HashMap;

use regex::{Regex, RegexBuilder};

use super::{in_word, same_letter};

/// What a rule finds.
#[derive(Clone, Debug)]
enum Find {
    /// Whole words in any case; a word is text and number slots.
    Words(Vec<Vec<Part>>),
    /// Exact characters in any case, anywhere, even inside a word.
    Text(Vec<char>),
    Pattern(Regex),
}

#[derive(Clone, Debug)]
enum Part {
    Text(Vec<char>),
    /// A number, named by the slot's name (lowercase) for the replacement to use.
    Number(String),
}

/// A pattern's compiled size may not pass this, so one bad line can't use a lot of memory.
const PATTERN_SIZE_LIMIT: usize = 1 << 20;

/// A rule's meaning, from its two sides as the file keeps them.
#[derive(Clone, Debug)]
pub(super) struct Rule {
    from: String,
    to: String,
    find: Find,
    /// The replacement's text: unquoted, and for words rules with `{name}` slots to fill.
    replacement: String,
}

/// The same file text gives the same rule, whatever it was compiled to.
impl PartialEq for Rule {
    fn eq(&self, other: &Self) -> bool {
        (&self.from, &self.to) == (&other.from, &other.to)
    }
}

/// Matches a pattern rule found in a line, by where each begins: the character after the last, and the replacement.
pub(super) type Hits = HashMap<usize, (usize, String)>;

impl Rule {
    /// `from` and `to` as the file keeps them: quoted text starts with `"`, a pattern with `~`.
    pub(super) fn new(from: &str, to: &str) -> Result<Rule, String> {
        let replacement = text_of(to);
        let find = if let Some(pattern) = from.strip_prefix('~') {
            let pattern = RegexBuilder::new(pattern.trim()).case_insensitive(true).size_limit(PATTERN_SIZE_LIMIT).build().map_err(pattern_error)?;
            Find::Pattern(pattern)
        } else if from.starts_with('"') {
            Find::Text(text_of(from).chars().collect())
        } else {
            let (words, names) = words_of(from)?;
            for name in slot_names(&replacement) {
                if !names.contains(&name) {
                    return Err(format!("{{{name}}} is in the replacement but not in the words before =>"));
                }
            }
            Find::Words(words)
        };
        Ok(Rule { from: from.to_owned(), to: to.to_owned(), find, replacement })
    }

    pub(super) fn is_pattern(&self) -> bool {
        matches!(self.find, Find::Pattern(_))
    }

    /// Whether a match has to start and end at a word's edge.
    pub(super) fn whole_words(&self) -> bool {
        matches!(self.find, Find::Words(_))
    }

    /// How long its words are, for trying the longest first; a number slot counts as one character.
    pub(super) fn length(&self) -> usize {
        match &self.find {
            Find::Words(words) => words.iter().flatten().map(|part| match part { Part::Text(text) => text.len(), Part::Number(_) => 1 }).sum::<usize>() + words.len(),
            Find::Text(text) => text.len(),
            Find::Pattern(_) => 0,
        }
    }

    /// Where a match starting at `start` ends, and what replaces it. A pattern's matches are `hits`, found
    /// beforehand by [`Rule::hits`].
    pub(super) fn match_at(&self, text: &[char], start: usize, hits: &Hits) -> Option<(usize, String)> {
        match &self.find {
            Find::Pattern(_) => hits.get(&start).cloned(),
            Find::Text(exact) => {
                let end = start + exact.len();
                (end <= text.len() && text[start..end].iter().zip(exact).all(|(&a, &b)| same_letter(a, b))).then(|| (end, self.replacement.clone()))
            }
            Find::Words(words) => {
                let mut at = start;
                let mut numbers: Vec<(&str, String)> = Vec::new();
                for (index, word) in words.iter().enumerate() {
                    if index > 0 {
                        let spaces = text[at..].iter().take_while(|c| c.is_whitespace()).count();
                        if spaces == 0 {
                            return None;
                        }
                        at += spaces;
                    }
                    for part in word {
                        match part {
                            Part::Text(literal) => {
                                let end = at + literal.len();
                                if end > text.len() || !text[at..end].iter().zip(literal).all(|(&a, &b)| same_letter(a, b)) {
                                    return None;
                                }
                                at = end;
                            }
                            Part::Number(name) => {
                                let end = number_end(text, at)?;
                                numbers.push((name, text[at..end].iter().collect()));
                                at = end;
                            }
                        }
                    }
                }
                (!in_word(text, at)).then(|| (at, fill(&self.replacement, &numbers)))
            }
        }
    }

    /// Every match of a pattern rule in `text`, none for the other kinds. A pattern is tried on the whole line
    /// once, so it can look at what comes before and after a match.
    pub(super) fn hits(&self, text: &[char]) -> Hits {
        let Find::Pattern(pattern) = &self.find else { return Hits::new() };
        let line: String = text.iter().collect();
        let mut starts: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();
        starts.push(line.len());
        let at = |byte: usize| starts.binary_search(&byte).unwrap_or_else(|next| next);
        let mut hits = Hits::new();
        for captures in pattern.captures_iter(&line) {
            let Some(found) = captures.get(0).filter(|found| !found.is_empty()) else { continue };
            let mut replacement = String::new();
            captures.expand(&self.replacement, &mut replacement);
            hits.insert(at(found.start()), (at(found.end()), replacement));
        }
        hits
    }
}

fn pattern_error(error: regex::Error) -> String {
    let reason = error.to_string();
    format!("the pattern after ~ doesn't work: {}", reason.lines().last().unwrap_or(&reason).trim_start_matches("error: "))
}

/// Where the number starting at `start` ends: digits, with a `,` or `.` between digits inside (3,000 and 2.5).
fn number_end(text: &[char], start: usize) -> Option<usize> {
    let digits = |from: usize| text[from.min(text.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut end = start + digits(start);
    if end == start {
        return None;
    }
    while matches!(text.get(end), Some(',' | '.')) && digits(end + 1) > 0 {
        end += 1 + digits(end + 1);
    }
    Some(end)
}

/// A rule's words as the parts of each word, and the names of its slots.
fn words_of(from: &str) -> Result<(Vec<Vec<Part>>, Vec<String>), String> {
    let mut names: Vec<String> = Vec::new();
    let mut words = Vec::new();
    for word in from.split_whitespace() {
        let mut parts = Vec::new();
        let mut literal = String::new();
        let mut rest = word;
        while !rest.is_empty() {
            if let Some((name, length)) = slot_at(rest) {
                if names.contains(&name) {
                    return Err(format!("{{{name}}} is used twice before =>"));
                }
                if matches!(parts.last(), Some(Part::Number(_))) && literal.is_empty() {
                    return Err("two number slots need something between them".into());
                }
                if !literal.is_empty() {
                    parts.push(Part::Text(std::mem::take(&mut literal).chars().collect()));
                }
                names.push(name.clone());
                parts.push(Part::Number(name));
                rest = &rest[length..];
            } else {
                let c = rest.chars().next().unwrap_or_default();
                literal.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
        if !literal.is_empty() {
            parts.push(Part::Text(literal.chars().collect()));
        }
        words.push(parts);
    }
    Ok((words, names))
}

/// The slot `{name}` starting `text`: its name in lowercase, and its length. A name is letters, digits and `_`,
/// not starting with a digit.
fn slot_at(text: &str) -> Option<(String, usize)> {
    let inner = text.strip_prefix('{')?;
    let length = inner.find('}')?;
    let name = &inner[..length];
    let mut chars = name.chars();
    let valid = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_');
    valid.then(|| (name.to_lowercase(), length + 2))
}

/// The names of the slots in `text`, in order.
pub(super) fn slot_names(text: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        rest = &rest[open..];
        match slot_at(rest) {
            Some((name, length)) => {
                names.push(name);
                rest = &rest[length..];
            }
            None => rest = &rest[1..],
        }
    }
    names
}

/// `text` with each `{name}` replaced by that name's number.
fn fill(text: &str, numbers: &[(&str, String)]) -> String {
    let mut filled = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        filled.push_str(&rest[..open]);
        rest = &rest[open..];
        match slot_at(rest).and_then(|(name, length)| Some((numbers.iter().find(|(known, _)| *known == name)?.1.as_str(), length))) {
            Some((number, length)) => {
                filled.push_str(number);
                rest = &rest[length..];
            }
            None => {
                filled.push('{');
                rest = &rest[1..];
            }
        }
    }
    filled + rest
}

/// `text` in double quotes, with `"` and `\` escaped.
pub(super) fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// What a side says: the text inside its quotes, or the side itself when unquoted.
pub(super) fn text_of(side: &str) -> String {
    match side.strip_prefix('"').and_then(|quoted| parse_quoted(quoted).ok()) {
        Some((text, _)) => text,
        None => side.to_owned(),
    }
}

/// The text of a quoted string whose opening quote is already taken, and what follows its closing quote.
pub(super) fn parse_quoted(text: &str) -> Result<(String, &str), String> {
    let mut quoted = String::new();
    let mut chars = text.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Ok((quoted, &text[at + 1..])),
            '\\' => match chars.clone().next() {
                Some((_, escaped @ ('"' | '\\'))) => {
                    quoted.push(escaped);
                    chars.next();
                }
                _ => quoted.push('\\'),
            },
            c => quoted.push(c),
        }
    }
    Err("a quote needs its closing \"".into())
}
