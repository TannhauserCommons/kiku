//! One word rule ready to match. A rule's two sides are kept as the file says them (`kicku`, `"$"`, `~ \d+ x`);
//! this reads them: plain words, number slots, quoted exact text or a pattern.

use regex_automata::{
    meta::{self, Regex},
    util::syntax,
    Input,
};

use super::{in_word, same_letter};
use crate::actions::matching::is_sentinel;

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

/// How many rules this thread has built, for tests that a rule is not built again.
#[cfg(test)]
thread_local! {
    pub(super) static COMPILED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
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

impl Rule {
    /// `from` and `to` as the file keeps them: quoted text starts with `"`, a pattern with `~`.
    pub(super) fn new(from: &str, to: &str) -> Result<Rule, String> {
        #[cfg(test)]
        COMPILED.with(|count| count.set(count.get() + 1));
        let replacement = text_of(to);
        let find = if let Some(pattern) = from.strip_prefix('~') {
            let pattern = Regex::builder()
                .syntax(syntax::Config::new().case_insensitive(true))
                .configure(meta::Config::new().nfa_size_limit(Some(PATTERN_SIZE_LIMIT)))
                .build(pattern.trim())
                .map_err(|error| pattern_error(&error))?;
            Find::Pattern(pattern)
        } else if from.starts_with('"') {
            Find::Text(text_of(from).chars().collect())
        } else {
            let (words, names) = words_of(from)?;
            // A quoted replacement is not checked: a brace naming a slot of the words is filled in and any other brace stays text, so it can hold `{label}`.
            if !to.starts_with('"') {
                for name in slot_names(&replacement) {
                    if !names.contains(&name) {
                        return Err(format!("{{{name}}} is in the replacement but not in the words before =>"));
                    }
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

    /// How many characters it is written to find, for trying the longest first: a number slot counts as one
    /// and a space between words as one.
    pub(super) fn length(&self) -> usize {
        match &self.find {
            Find::Words(words) => words.iter().flatten().map(|part| match part { Part::Text(text) => text.len(), Part::Number(_) => 1 }).sum::<usize>() + words.len() - 1,
            Find::Text(text) => text.len(),
            Find::Pattern(_) => 0,
        }
    }

    /// Whether it has a number slot, which loses a tie in length to a rule with only fixed text.
    pub(super) fn has_slots(&self) -> bool {
        matches!(&self.find, Find::Words(words) if words.iter().flatten().any(|part| matches!(part, Part::Number(_))))
    }

    /// Where a match starting at `start` ends, and what replaces it. A pattern looks through `search`, made
    /// for the line by [`Rule::search`].
    pub(super) fn match_at(&self, text: &[char], start: usize, search: &mut Search) -> Option<(usize, String)> {
        match &self.find {
            Find::Pattern(pattern) => search.hit_at(pattern, &self.replacement, start),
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

    /// What a pattern rule searches in `text`: the stretches between the markers of inline paste actions, so a
    /// pattern can neither take a marker nor match across one. Empty for the other kinds.
    pub(super) fn search(&self, text: &[char]) -> Search {
        if !self.is_pattern() {
            return Search::default();
        }
        let line: String = text.iter().collect();
        let mut bytes: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();
        bytes.push(line.len());
        let mut stretches = Vec::new();
        let mut start = 0;
        for stretch in text.split(|&c| is_sentinel(c)) {
            if !stretch.is_empty() {
                stretches.push(start..start + stretch.len());
            }
            start += stretch.len() + 1;
        }
        Search { line, bytes, stretches, found: None }
    }
}

/// What a pattern looks through in one line. The pattern reads the whole line, markers included, but only
/// matches inside a stretch between markers: `^` and `$` are the line's real edges, so a paste neither ends
/// a stretch's text for them nor starts a new line.
#[derive(Default)]
pub(super) struct Search {
    line: String,
    /// The byte each character starts at, then the line's length.
    bytes: Vec<usize>,
    /// The characters between markers.
    stretches: Vec<std::ops::Range<usize>>,
    /// The first match found from a place on, so a line is not searched again for each character.
    found: Option<(usize, Option<Hit>)>,
}

/// A match: where it starts and ends in the line, and what replaces it.
type Hit = (usize, usize, String);

impl Search {
    /// The match starting at `at`, searching from there so that text an earlier rule took is not looked at.
    fn hit_at(&mut self, pattern: &Regex, replacement: &str, at: usize) -> Option<(usize, String)> {
        let kept = matches!(&self.found, Some((from, hit)) if *from <= at && hit.as_ref().is_none_or(|hit| hit.0 >= at));
        if !kept {
            self.found = Some((at, self.next_hit(pattern, replacement, at)));
        }
        self.found.as_ref()?.1.as_ref().filter(|hit| hit.0 == at).map(|hit| (hit.1, hit.2.clone()))
    }

    /// The first match of more than nothing starting at or after `from`.
    fn next_hit(&self, pattern: &Regex, replacement: &str, from: usize) -> Option<Hit> {
        let mut captures = pattern.create_captures();
        for stretch in self.stretches.iter().filter(|stretch| stretch.end > from) {
            let char_at = |byte: usize| self.bytes.binary_search(&byte).unwrap_or_else(|next| next);
            let mut local = from.max(stretch.start);
            while local < stretch.end {
                let input = Input::new(&self.line).range(self.bytes[local]..self.bytes[stretch.end]);
                pattern.search_captures(&input, &mut captures);
                let Some(found) = captures.get_match() else { break };
                if found.is_empty() {
                    local = char_at(found.start()) + 1;
                    continue;
                }
                let mut replaced = String::new();
                captures.interpolate_string_into(&self.line, replacement, &mut replaced);
                return Some((char_at(found.start()), char_at(found.end()), replaced));
            }
        }
        None
    }
}

fn pattern_error(error: &meta::BuildError) -> String {
    let reason = match error.syntax_error() {
        Some(syntax) => syntax.to_string(),
        None => error.to_string(),
    };
    format!("the pattern after ~ doesn't work: {}", reason.lines().last().unwrap_or(&reason).trim_start_matches("error: "))
}

/// Where the number starting at `start` ends: digits, with a `,` or `.` between digits inside (3,000 and 2.5).
fn number_end(text: &[char], start: usize) -> Option<usize> {
    // The middle of a number, such as the 5 of 3.5, is not where one starts.
    if start >= 2 && matches!(text[start - 1], ',' | '.') && text[start - 2].is_ascii_digit() {
        return None;
    }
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
