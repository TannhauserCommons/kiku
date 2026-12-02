//! Word rules: fixed swaps, words to listen for and simple transforms applied to captions and dictation,
//! kept in `%APPDATA%\kiku\words.txt`, a plain file people and assistants edit. Kiku reloads it when it
//! changes, and edits it keeping its comments and order.
//!
//! ```text
//! kicku => Kiku          # whole words or a phrase, any case, become the text after => as written
//! "$" => " $"            # in double quotes: exact characters anywhere (say$300), or text kept as written
//! {n} percent => {n}%    # {n} is a number, put back where the replacement says
//! ~ colou?r => color     # a pattern (regular expression), tried after the other rules
//! @ Tannhauser           # a word to listen for
//! @ Lull :2.5            # listened for more strongly than the rest (their strength is in settings)
//! ! lowercase            # a transform, applied in the order listed
//! [Discord]              # what follows applies only to Discord ("You" is the mic)
//! gg => good game
//! ```

use std::{
    collections::HashMap,
    fmt, fs, io,
    ops::RangeInclusive,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

mod rule;

use rule::Rule;

use crate::{
    actions::{
        self,
        matching::{Chunk, Index, Part, Said, Trigger},
        Action, Effect, Step,
    },
    engine::Hotword,
    file_watch::FileWatch,
    keybinds::Key,
    log, paths, transcripts,
};

/// What a line of dictation turns into.
enum Piece {
    /// Text ready to paste.
    Text(String),
    /// A whole-line snippet, pasted exactly: a space comes only before text that follows it.
    Snippet(String),
    Press(Vec<Key>),
}

/// What a new file starts with.
pub const HEADER: &str = "\
# Kiku's word rules. Kiku reloads this file whenever it is saved.
#   kicku => Kiku       these words, any case, become the text after => (nothing after it deletes them)
#   \"$\" => \" $\"       in double quotes, exact characters anywhere (say$300 becomes say $300); on the right, spaces and # are kept
#   {n} percent => {n}% {n} stands for a number and is put back (40 percent becomes 40%)
#   ~ colou?r => color  a pattern (a regular expression) for what the rest can't say; $1 puts back its first group
#   @ Tannhauser        a word to listen for, in every app (Parakeet Unified listens)
#   @ Lull :2.5         listened for with a strength of its own (Settings → Words sets the rest's; 1.5 at first)
#   ! lowercase         a transform: lowercase, no-trailing-punctuation or capitalise
#   > select all => press ctrl+a     a command: said as a whole line in dictation, it presses the keys
#   > my email => paste me@example.com   said anywhere in a sentence in dictation, it pastes the text
#   [Discord]           what follows applies only to Discord; [You] is your mic
# Settings → Words picks whether rules and transforms apply to captions, dictation or both.
";

/// What "Copy instructions for an assistant" copies: how to edit the file, ending where the user adds their request.
pub const ASSISTANT_INSTRUCTIONS: &str = "\
I use Kiku for live captions and dictation on Windows. Change what it does to my words before it shows or types them.

The steps live in one plain text file, %APPDATA%\\kiku\\words.txt, which Kiku reloads as soon as it is saved. One entry per line:

    # a comment; a # with spaces around it and text after it also starts a comment at the end of a rule, @ or ! line (not a > line), while a # ending the line is kept, so hashtag => # works
    kicku => Kiku        a rule: these words or this phrase, in any case and only as whole words (punctuation next to them is fine), become the text after => exactly as written
    um =>                nothing after => deletes the words
    \"$\" => \" $\"          double quotes round the words match those exact characters anywhere, in any case, even inside a word or glued to a symbol (say$300 becomes say $300); double quotes round the replacement keep its spaces and any #; inside quotes write \\\" for a quote and \\\\ for a backslash; a word that really starts with a quote or ~ needs quotes
    {n} percent => {n}%  {n} (any name in braces) matches one number as written, such as 40, 3,000 or 2.5, and goes back where the replacement says; every slot in an unquoted replacement must be in the words, and slots work in unquoted words only, and a quoted replacement still puts back the numbers the words bound (\"{n}\" is the number) and keeps any other brace as text
    ~ colou?r => color   a pattern, for what the rest can't say: a regular expression (Rust's syntax, in any case unless it says (?-i)) with $1, $2 or ${name} putting back what its groups matched and $$ for a dollar sign; ^ and $ are the start and end of the whole line; tried after every other rule where both can match at the same place in the line, and skipped with a reason if it can't be read
    @ Tannhauser         a name or word Kiku should listen for, in every app whatever section it is in (only Parakeet Unified listens; other models ignore it)
    @ Lull :2.5          listened for with a strength of its own, from 0.5 to 4 (Settings → Words sets the strength of the rest, 1.5 at first)
    ! lowercase          a transform; the built-in ones are lowercase, no-trailing-punctuation and capitalise (the first letter)
    > select all => press ctrl+a      a command: when what I dictate is only this phrase (case and punctuation aside), press the keys instead of typing; names like Enter, Tab, Esc, Up, Home, Page Down, F1 to F24, joined by +
    > my email => paste me@example.com
    [Discord]            the lines after it apply only to this app, named as Kiku shows it; [You] is my microphone

Lines before the first [App] line apply everywhere. Rules run before transforms, the general ones before an app's, and transforms in the order listed. Where rules overlap, the longest wins; a second rule for the same words in the same section is skipped. Rules without quotes, {n} or ~ are fixed text with no patterns or wildcards, so prefer them and reach for the others only when needed. A space a replacement adds is dropped where one is already there and at the start or end of the line, so \"$\" => \" $\" turns say$300 into say $300 and leaves pay $5 alone. A deletion takes the space before punctuation that follows it. When a rule's words start a sentence with a capital, the sentence keeps it (a replacement written all in lowercase, or after a deletion the next word, gets the capital) unless Settings → Words turns that off.

Use rules for fixed swaps and deletions, such as a misheard name to its spelling, a word to an emoji, or dropping \"um\". Names and words Kiku keeps mishearing go on @ lines, which help the model hear them; a rule only changes the text afterwards, so rewriting a real word with one changes it everywhere it is said. A word still misheard can be given a higher strength, but the stronger it is, the likelier it is heard where a similar word was said; toward 4 that starts to happen. Settings → Words in Kiku chooses whether rules and transforms apply to captions (the panel, captions mode, History and Kiku's MCP server), to dictation (what Kiku types or pastes, where an app's lines apply to the app being typed into) or both; by default rules apply to both and transforms to dictation.

Actions (> lines) work only when I dictate, never in captions, History or Kiku's MCP server, and an app's section applies when I dictate into that app and wins over the general ones. A > line takes no comment at its end: its text after \"paste \" is pasted exactly as written, so a # there is pasted too. A snippet, like \"my email\" above, replaces its phrase anywhere in a dictated sentence with the text after \"paste \", where \\n is a line break, \\t a tab and \\\\ a backslash; said alone it is pasted exactly. Snippets match whole words, longest phrase first; number words from zero to twenty also match digits. Win+L is refused. Choose distinctive phrases: a command fires whenever the whole line is its phrase, so \"select all\" said alone presses the keys, and a snippet's text never appears in captions, History, the log or the MCP server. My undo shortcut takes back a snippet's paste, not a key press.

For several steps in one phrase (pastes, key presses, files, opening things, scripts, Kiku's own actions such as starting dictation), voice macros live in %APPDATA%\\kiku\\custom\\macros.toml. Read the README.md beside it first: it has every step, variable, trigger and mode, how dictation is set up (hold or toggle, release delay, stop phrases), and the safety rules. Keep my values in variables.toml, never in a macro, and do not read variables.toml back to me unless I ask. Never route its values through {selection} or copy = true. You can't approve a script or turn on running programs: only I can, in Kiku's Macros tab.

Edit the file in place, keeping my comments and the order of what is there. What I want:
";

/// Where text goes: shown as captions (the panel, captions mode, History, the MCP server) or typed by dictation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Output {
    Captions,
    Dictation,
}

/// Which outputs a kind of entry applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Captions,
    Dictation,
    Both,
}

impl Scope {
    pub const ALL: [Scope; 3] = [Scope::Captions, Scope::Dictation, Scope::Both];

    pub fn name(self) -> &'static str {
        match self {
            Scope::Captions => "Captions",
            Scope::Dictation => "Dictation",
            Scope::Both => "Both",
        }
    }

    pub fn covers(self, output: Output) -> bool {
        match self {
            Scope::Both => true,
            Scope::Captions => output == Output::Captions,
            Scope::Dictation => output == Output::Dictation,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Scope::Captions => "captions",
            Scope::Dictation => "dictation",
            Scope::Both => "both",
        }
    }
}

/// How strongly the model listens for an `@` word without a strength of its own, until settings change it.
pub const DEFAULT_STRENGTH: f32 = 1.5;
/// The strengths settings offer. Toward the top, words start to be heard where they weren't said.
pub const STRENGTHS: RangeInclusive<f32> = 0.5..=4.0;
/// The strongest a word may be in the file, for trying past what settings offer.
const MAX_STRENGTH: f32 = 10.0;

/// A strength as the file and settings write it, to a tenth.
pub fn strength_text(strength: f32) -> String {
    format!("{}", (strength * 10.0).round() / 10.0)
}

/// A strength the file or settings give, if it is one: a number above 0, up to [`MAX_STRENGTH`].
fn read_strength(text: &str) -> Option<f32> {
    text.parse::<f32>().ok().filter(|strength| *strength > 0.0 && *strength <= MAX_STRENGTH)
}

/// Where word rules and transforms apply, kept as `words.*` lines in settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WordSettings {
    pub rules: Scope,
    pub transforms: Scope,
    /// The model listens for the `@` words, on models that can.
    pub hotwords: bool,
    /// How strongly it listens for the words without a strength of their own.
    pub strength: f32,
    /// A rule that swaps or deletes the capitalised start of a sentence keeps the sentence's capital.
    pub capitals: bool,
}

impl Default for WordSettings {
    fn default() -> Self {
        Self { rules: Scope::Both, transforms: Scope::Dictation, hotwords: true, strength: DEFAULT_STRENGTH, capitals: true }
    }
}

impl WordSettings {
    /// Applies one `words.*` settings line; anything unknown keeps its default.
    pub fn apply_setting(&mut self, key: &str, value: &str) {
        let scope = Scope::ALL.into_iter().find(|scope| scope.id() == value);
        match key.strip_prefix("words.").unwrap_or(key) {
            "rules" => self.rules = scope.unwrap_or(self.rules),
            "transforms" => self.transforms = scope.unwrap_or(self.transforms),
            "hotwords" => self.hotwords = value != "off",
            "capitals" => self.capitals = value != "off",
            // 0.2.6 named its three strengths.
            "strength" => self.strength = match value {
                "gentle" => 1.0,
                "normal" => DEFAULT_STRENGTH,
                "strong" => 2.5,
                number => read_strength(number).unwrap_or(self.strength),
            },
            _ => {}
        }
    }

    pub fn to_settings(&self) -> String {
        let on = |on: bool| if on { "on" } else { "off" };
        let (hotwords, capitals) = (on(self.hotwords), on(self.capitals));
        let (rules, transforms, strength) = (self.rules.id(), self.transforms.id(), strength_text(self.strength));
        format!("words.rules = {rules}\nwords.transforms = {transforms}\nwords.hotwords = {hotwords}\nwords.strength = {strength}\nwords.capitals = {capitals}\n")
    }
}

/// A built-in change to a whole line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    Lowercase,
    NoTrailingPunctuation,
    /// Upper-cases the first letter.
    Capitalise,
}

impl Transform {
    pub const ALL: [Transform; 3] = [Transform::Lowercase, Transform::NoTrailingPunctuation, Transform::Capitalise];

    /// Its name in the file.
    pub fn name(self) -> &'static str {
        match self {
            Transform::Lowercase => "lowercase",
            Transform::NoTrailingPunctuation => "no-trailing-punctuation",
            Transform::Capitalise => "capitalise",
        }
    }

    pub(crate) fn named(name: &str) -> Option<Transform> {
        let name = if name.eq_ignore_ascii_case("capitalize") { "capitalise" } else { name };
        Self::ALL.into_iter().find(|transform| transform.name().eq_ignore_ascii_case(name))
    }

    pub(crate) fn apply(self, text: &str) -> String {
        match self {
            Transform::Lowercase => text.to_lowercase(),
            Transform::NoTrailingPunctuation => text.trim_end().trim_end_matches(closes).to_owned(),
            Transform::Capitalise => match text.char_indices().find(|(_, c)| c.is_alphabetic()) {
                Some((at, first)) => format!("{}{}{}", &text[..at], first.to_uppercase(), &text[at + first.len_utf8()..]),
                None => text.to_owned(),
            },
        }
    }
}

/// What an entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// These words become `to` as written; an empty `to` deletes them.
    Rule { from: String, to: String },
    /// A word to listen for, and how strongly if not as strongly as settings say.
    Word { word: String, strength: Option<f32> },
    Transform(Transform),
    /// A voice action, used only by dictation.
    Action(Action),
}

/// An entry in the file, with the app section it is in (`None` before the first section).
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub section: Option<String>,
    pub kind: Kind,
    /// A rule ready to match, if it is one that reads.
    rule: Option<Rule>,
    /// The line it was read from, so reading the file again can keep a rule compiled for the same text.
    text: String,
    /// Its line in the file, from 0.
    line: usize,
}

impl Entry {
    /// Whether it is in `app`'s section, or with `None` before any section.
    pub fn is_in(&self, app: Option<&str>) -> bool {
        same_section(self.section.as_deref(), app)
    }
}

/// The parsed file, with its lines as written so edits keep comments and order.
#[derive(Clone, Default, PartialEq)]
pub struct Words {
    lines: Vec<String>,
    entries: Vec<Entry>,
    /// Lines that couldn't be read: their number, from 1, and why.
    pub skipped: Vec<(usize, String)>,
    /// The voice actions, looked up when dictating.
    index: Index<Action>,
}

/// Counts only: the lines can hold snippet text.
impl fmt::Debug for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Words").field("lines", &self.lines.len()).field("entries", &self.entries.len()).field("skipped", &self.skipped.len()).finish()
    }
}

impl Words {
    /// What dictating `said` (finished lines, in order) does in the app labelled `app`: the text to paste, with
    /// snippets spliced in, and the keys commands press, in order.
    pub fn plan(&self, said: &[String], app: &str, settings: &WordSettings) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut text = String::new();
        let mut after_snippet = false;
        for piece in self.pieces(said, app, settings, |action| match &action.effect { Effect::Paste(text) => text.reveal().to_owned(), Effect::Press(_) => String::new() }) {
            if after_snippet && !matches!(piece, Piece::Press(_)) {
                text.push(' ');
            }
            after_snippet = matches!(piece, Piece::Snippet(_));
            match piece {
                Piece::Text(more) | Piece::Snippet(more) => text.push_str(&more),
                Piece::Press(keys) => {
                    if !text.is_empty() {
                        steps.push(Step::Paste(actions::Private::new(std::mem::take(&mut text))));
                    }
                    steps.push(Step::Press(keys));
                }
            }
        }
        if !text.is_empty() {
            steps.push(Step::Paste(actions::Private::new(text)));
        }
        steps
    }

    /// Each line said as dictation types it, `shown` giving what a snippet is replaced with.
    fn pieces(&self, said: &[String], app: &str, settings: &WordSettings, shown: impl Fn(&Action) -> String) -> Vec<Piece> {
        let apply = |line: &str| self.apply(line, app, Output::Dictation, settings);
        if self.index.is_empty() {
            let typed = |line: String| (!line.trim().is_empty()).then(|| Piece::Text(format!("{line} ")));
            return said.iter().filter_map(|line| typed(apply(line))).collect();
        }
        let sections = self.index.sections(app);
        let piece = |line: &String| match sections.said(line, apply)? {
            Said::Line(action, _) => Some(match &action.effect {
                Effect::Press(keys) => Piece::Press(keys.clone()),
                Effect::Paste(_) => Piece::Snippet(shown(action)),
            }),
            Said::Text(chunks) => {
                let mut text: String = chunks.into_iter().map(|chunk| match chunk {
                    Chunk::Text(text) => text,
                    Chunk::Trigger(action) => shown(action),
                }).collect();
                text.push(' ');
                Some(Piece::Text(text))
            }
        };
        said.iter().filter_map(piece).collect()
    }

    /// Adds `action` at the end of everywhere's entries or of `app`'s section (made if missing); a phrase
    /// already there is refused.
    pub fn add_action(&mut self, action: &Action, app: Option<&str>) -> Result<(), String> {
        let kind = Kind::Action(action.clone());
        if self.has_same(&kind, app) {
            return Err("There is an action for those words already".into());
        }
        self.insert_entry(action.to_line(), kind, app).map_err(|()| "That action can't be written to the file".into())
    }
}

/// What one line of the file says.
enum Parsed {
    Nothing,
    Section(String),
    /// A rule comes with its compiled self, so the file is compiled once.
    Entry(Kind, Option<Rule>),
}

impl Words {
    pub fn parse(text: &str) -> Words {
        let mut words = Words { lines: text.lines().map(str::to_owned).collect(), ..Default::default() };
        words.read_lines();
        words
    }

    /// [`Words::parse`] for a file that changed from `before`: a line it still has keeps the rule compiled for it.
    fn parse_after(text: &str, before: &Words) -> Words {
        let mut words = Words { lines: text.lines().map(str::to_owned).collect(), entries: before.entries.clone(), ..Default::default() };
        words.read_lines();
        words
    }

    /// The file's text, as written with any edits.
    pub fn to_text(&self) -> String {
        self.lines.iter().map(|line| format!("{line}\n")).collect()
    }

    /// Every entry, in file order.
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// The words to listen for, from every section, each with its own strength or else `strength`.
    pub fn hotwords(&self, strength: f32) -> Vec<Hotword> {
        let hotword = |entry: &Entry| match &entry.kind {
            Kind::Word { word, strength: own } => Some(Hotword { text: word.clone(), boost: own.unwrap_or(strength) }),
            _ => None,
        };
        self.entries.iter().filter_map(hotword).collect()
    }

    /// `text` as it reaches `output`, said by (captions) or typed into (dictation) the app labelled `app`,
    /// with the steps `settings` turn on for it.
    pub fn apply(&self, text: &str, app: &str, output: Output, settings: &WordSettings) -> String {
        self.run(text, app, settings.rules.covers(output), settings.transforms.covers(output), settings.capitals)
    }

    /// A caption on its way to dictation (the paste shortcut): only the steps dictation has and captions lack,
    /// since the caption had the rest.
    pub fn apply_to_caption(&self, text: &str, app: &str, settings: &WordSettings) -> String {
        let only_dictation = |scope: Scope| scope == Scope::Dictation;
        self.run(text, app, only_dictation(settings.rules), only_dictation(settings.transforms), settings.capitals)
    }

    /// What `text` becomes in captions and dictation, everywhere and then in each app with a section where
    /// that differs, labelled for the Words tab's Try box.
    pub fn preview(&self, text: &str, settings: &WordSettings) -> Vec<(String, String)> {
        self.preview_with(text, settings, |app| self.dictation_preview(text, app, settings))
    }

    /// [`Words::preview`] with `dictation` giving what dictating the text in an app shows.
    pub(crate) fn preview_with(&self, text: &str, settings: &WordSettings, dictation: impl Fn(&str) -> String) -> Vec<(String, String)> {
        let mut shown = Vec::new();
        let result = |app: &str, output| match output {
            Output::Captions => self.apply(text, app, output, settings),
            Output::Dictation => dictation(app),
        };
        for (name, output) in [("Captions", Output::Captions), ("Dictation", Output::Dictation)] {
            let everywhere = result("", output);
            shown.push((name.to_owned(), everywhere.clone()));
            for app in self.sections() {
                let in_app = result(app, output);
                if in_app != everywhere {
                    shown.push((format!("{name} in {app}"), in_app));
                }
            }
        }
        shown
    }

    /// Dictating `text` in `app` as the Try box shows it: a snippet as `[phrase]`, a command as `[press keys]`.
    fn dictation_preview(&self, text: &str, app: &str, settings: &WordSettings) -> String {
        let pieces = self.pieces(&[text.to_owned()], app, settings, Action::shown);
        let shown: String = pieces.into_iter().map(|piece| match piece { Piece::Text(text) | Piece::Snippet(text) => text, Piece::Press(keys) => actions::press_shown(&keys) }).collect();
        shown.strip_suffix(' ').unwrap_or(&shown).to_owned()
    }

    /// The apps with a section, once each, in file order.
    pub fn sections(&self) -> Vec<&str> {
        let mut apps: Vec<&str> = Vec::new();
        for app in self.entries.iter().filter_map(|entry| entry.section.as_deref()) {
            if !apps.iter().any(|known| known.eq_ignore_ascii_case(app)) {
                apps.push(app);
            }
        }
        apps
    }

    /// Adds a rule turning `from` into `to`, everywhere or in `app`'s section (made at the end if missing).
    ///
    /// Words or a replacement the file would read as something else (holding `=>` or ` # ` and text, starting
    /// with `@`, `!`, `[`, `~` or a quote, or with spaces at its ends) are written in quotes, which for the
    /// words also means exact characters anywhere.
    pub fn add_rule(&mut self, from: &str, to: &str, app: Option<&str>) -> Result<(), String> {
        // Spaces at the ends are text the person typed, so words with them are kept as they are, in quotes.
        let exact = from != from.trim();
        let from = if exact { from.to_owned() } else { from.split_whitespace().collect::<Vec<_>>().join(" ") };
        if from.trim().is_empty() {
            return Err("A rule needs the words to replace".into());
        }
        // A side is tried as it is, then quoted; text that would read as a pattern, a quote or a slot is only quoted.
        let ways = |text: &str, plain: bool| if plain { vec![text.to_owned(), rule::quote(text)] } else { vec![rule::quote(text)] };
        let froms = ways(&from, !exact && !from.starts_with(['"', '~']) && rule::slot_names(&from).is_empty());
        let tos = ways(to, !to.starts_with('"') && to == to.trim() && rule::slot_names(to).is_empty());
        for (written_from, written_to) in froms.iter().flat_map(|from| tos.iter().map(move |to| (from, to))) {
            let line = if written_to.is_empty() { format!("{written_from} =>") } else { format!("{written_from} => {written_to}") };
            let Ok(Parsed::Entry(rule @ Kind::Rule { .. }, compiled)) = parse_line(&line) else { continue };
            let Kind::Rule { from: read_from, to: read_to } = &rule else { continue };
            if rule::text_of(read_from) != from || rule::text_of(read_to) != to {
                continue;
            }
            if self.has_same(&rule, app) {
                return Err("Those words already have a rule".into());
            }
            // The line was just read as this rule, so it is inserted as it is, with the rule already compiled.
            self.insert(line, compiled.map(|compiled| (rule, compiled)), app);
            return Ok(());
        }
        Err("Those words can't be written as a rule".into())
    }

    /// Whether `app`'s section (everywhere's with `None`) has a rule for the same words or an action for the
    /// same phrase as `kind`.
    fn has_same(&self, kind: &Kind, app: Option<&str>) -> bool {
        let key = once_per_section(kind).map(|(key, _)| key);
        key.is_some() && self.entries.iter().any(|entry| entry.is_in(app) && once_per_section(&entry.kind).map(|(key, _)| key) == key)
    }

    /// Adds a word to listen for, unless it is listed already.
    pub fn add_word(&mut self, word: &str) -> Result<(), String> {
        let word = word.trim();
        if self.entries.iter().any(|entry| matches!(&entry.kind, Kind::Word { word: known, .. } if known.eq_ignore_ascii_case(word))) {
            return Ok(());
        }
        let kind = Kind::Word { word: word.to_owned(), strength: None };
        self.insert_entry(format!("@ {word}"), kind, None).map_err(|()| "Type one word or name to listen for".into())
    }

    /// Gives the word to listen for in the line holding an entry like `entry` a strength of its own, or with
    /// `None` the one settings give, keeping a comment after it; returns whether there was one.
    pub fn set_strength(&mut self, entry: &Entry, strength: Option<f32>) -> bool {
        let Kind::Word { word, .. } = &entry.kind else { return false };
        let Some(line) = self.line_of(entry) else { return false };
        let comment = self.lines[line][without_comment(&self.lines[line]).trim_end().len()..].to_owned();
        let strength = strength.map(|strength| format!(" :{}", strength_text(strength))).unwrap_or_default();
        self.lines[line] = format!("@ {word}{strength}{comment}");
        self.read_lines();
        true
    }

    /// Removes the line holding an entry like `entry`; returns whether there was one.
    pub fn remove(&mut self, entry: &Entry) -> bool {
        let Some(line) = self.line_of(entry) else { return false };
        self.lines.remove(line);
        self.read_lines();
        true
    }

    /// The line holding an entry like `entry`: the one it was read from if it is still there, else the first like it.
    fn line_of(&self, entry: &Entry) -> Option<usize> {
        let same = |e: &&Entry| e.kind == entry.kind && e.is_in(entry.section.as_deref());
        self.entries.iter().filter(same).min_by_key(|e| e.line != entry.line).map(|e| e.line)
    }

    /// Inserts `line` if it reads back as `kind`, which rules out text the file's format would read otherwise.
    fn insert_entry(&mut self, line: String, kind: Kind, app: Option<&str>) -> Result<(), ()> {
        match parse_line(&line) {
            Ok(Parsed::Entry(read, rule)) if read == kind => {
                self.insert(line, rule.map(|rule| (read, rule)), app);
                Ok(())
            }
            _ => Err(()),
        }
    }

    /// Puts `line` after the last entry of `app`'s section, or of the lines before any section; a missing
    /// section is added at the end.
    fn insert(&mut self, line: String, compiled: Option<(Kind, Rule)>, app: Option<&str>) {
        // Only headers are read here: a pattern elsewhere in the file is not compiled again.
        let headers: Vec<(usize, Option<String>)> = std::iter::once((0, None))
            .chain(self.lines.iter().enumerate().filter_map(|(at, text)| section_header(text).map(|name| (at + 1, Some(name)))))
            .collect();
        let Some(index) = headers.iter().rposition(|(_, name)| same_section(name.as_deref(), app)) else {
            if self.lines.last().is_some_and(|last| !last.trim().is_empty()) {
                self.lines.push(String::new());
            }
            self.lines.extend([format!("[{}]", app.unwrap_or_default()), line.clone()]);
            return self.read_lines_with(compiled.map(|compiled| (line, compiled)));
        };
        let (start, end) = (headers[index].0, headers.get(index + 1).map_or(self.lines.len(), |&(next, _)| next - 1));
        let last_entry = self.entries.iter().map(|entry| entry.line).rfind(|line| (start..end).contains(line));
        let last_text = (start..end).rev().find(|&at| !self.lines[at].trim().is_empty());
        let at = last_entry.or(last_text).map_or(start, |last| last + 1);
        if at < self.lines.len() && self.lines[at].trim_start().starts_with('[') {
            self.lines.insert(at, String::new());
        }
        self.lines.insert(at, line.clone());
        self.read_lines_with(compiled.map(|compiled| (line, compiled)));
    }

    fn read_lines(&mut self) {
        self.read_lines_with(None);
    }

    /// Reads `lines` again. A line that was a rule before, and `added`, a line just validated, keep the rule
    /// already compiled for them instead of compiling every pattern in the file again.
    fn read_lines_with(&mut self, added: Option<(String, (Kind, Rule))>) {
        let mut known: HashMap<String, (Kind, Rule)> = std::mem::take(&mut self.entries).into_iter().filter_map(|entry| Some((entry.text, (entry.kind, entry.rule?)))).collect();
        known.extend(added);
        self.skipped = Vec::new();
        let mut section: Option<String> = None;
        let mut firsts: HashMap<(Option<String>, Once), usize> = HashMap::new();
        for (at, text) in self.lines.iter().enumerate() {
            let parsed = match known.get(text) {
                Some((kind, rule)) => Ok(Parsed::Entry(kind.clone(), Some(rule.clone()))),
                None => parse_line(text),
            };
            match parsed {
                Ok(Parsed::Nothing) => {}
                Ok(Parsed::Section(name)) => section = Some(name),
                Ok(Parsed::Entry(kind, rule)) => {
                    if let Some((key, used)) = once_per_section(&kind) {
                        let key = (section.as_ref().map(|name| name.to_lowercase()), key);
                        if let Some(first) = firsts.get(&key) {
                            self.skipped.push((at + 1, format!("{used} on line {first}")));
                            continue;
                        }
                        firsts.insert(key, at + 1);
                    }
                    self.entries.push(Entry { section: section.clone(), kind, rule, text: text.clone(), line: at });
                }
                Err(why) => self.skipped.push((at + 1, why)),
            }
        }
        let triggers = self.entries.iter().filter_map(|entry| match &entry.kind {
            Kind::Action(action) => Some(Trigger {
                section: entry.section.as_deref(),
                phrase: actions::tokens(&action.phrase).into_iter().map(Part::Word).collect(),
                anywhere: matches!(action.effect, Effect::Paste(_)),
                value: action.clone(),
            }),
            _ => None,
        });
        self.index = Index::build(triggers);
    }

    /// Rules, everywhere and then in `app`'s section, then transforms in the same order; `capitals` as
    /// [`WordSettings::capitals`].
    fn run(&self, text: &str, app: &str, rules: bool, transforms: bool, capitals: bool) -> String {
        let scopes = [None, Some(app)];
        let mut text = text.to_owned();
        if rules {
            for scope in scopes {
                let mut swaps: Vec<&Rule> = self.entries.iter().filter(|e| e.is_in(scope)).filter_map(|e| e.rule.as_ref()).collect();
                // Longest first, a rule with number slots after a fixed one as long, patterns after every other rule; a stable sort keeps the file's order between the rest. The order only settles rules that can match at the same place: the text is read left to right, so a pattern starting earlier still wins over a fixed rule starting later.
                swaps.sort_by_key(|swap| (swap.is_pattern(), std::cmp::Reverse(swap.length()), swap.has_slots()));
                if !swaps.is_empty() {
                    text = replace(&text, &swaps, capitals);
                }
            }
        }
        if transforms {
            for scope in scopes {
                for entry in self.entries.iter().filter(|e| e.is_in(scope)) {
                    if let Kind::Transform(transform) = entry.kind {
                        text = transform.apply(&text);
                    }
                }
            }
        }
        text
    }
}

fn same_section(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// What a section may hold only once: a rule's words or an action's phrase, case and spacing aside.
#[derive(PartialEq, Eq, Hash)]
enum Once {
    Rule(Vec<String>),
    Action(Vec<String>),
}

/// What `kind` may be only once per section, and what a second one is told, before the first one's line.
fn once_per_section(kind: &Kind) -> Option<(Once, &'static str)> {
    match kind {
        // Quoted text keeps its spaces, which count; a pattern is compared as written, since \d and \D differ.
        Kind::Rule { from, .. } if from.starts_with('~') => Some((Once::Rule(vec![from.clone()]), "this pattern already has a rule")),
        Kind::Rule { from, .. } if from.starts_with('"') => Some((Once::Rule(vec![from.to_lowercase()]), "these words already have a rule")),
        Kind::Rule { from, .. } => Some((Once::Rule(from.split_whitespace().map(str::to_lowercase).collect()), "these words already have a rule")),
        Kind::Action(action) => Some((Once::Action(actions::tokens(&action.phrase)), "this phrase is already used")),
        Kind::Word { .. } | Kind::Transform(_) => None,
    }
}

/// A line of the file, or why it can't be read.
/// The app a `[App]` line names, read without compiling any rule.
fn section_header(line: &str) -> Option<String> {
    if !line.trim_start().starts_with('[') {
        return None;
    }
    match parse_line(line) {
        Ok(Parsed::Section(name)) => Some(name),
        _ => None,
    }
}

fn parse_line(line: &str) -> Result<Parsed, String> {
    // Read before comments and rules: a snippet's text may hold ` # ` and `=>`.
    if let Some(action) = line.trim().strip_prefix('>') {
        return actions::parse(action).map(|action| Parsed::Entry(Kind::Action(action), None));
    }
    let is_rule = !line.trim_start().starts_with(['[', '@', '!']);
    let line = if is_rule { rule_without_comment(line) } else { without_comment(line) }.trim();
    if line.is_empty() {
        return Ok(Parsed::Nothing);
    }
    if let Some(name) = line.strip_prefix('[') {
        let name = name.strip_suffix(']').ok_or("a section needs a closing ]")?.trim();
        return if name.is_empty() { Err("a section needs an app's name".into()) } else { Ok(Parsed::Section(name.to_owned())) };
    }
    if let Some(word) = line.strip_prefix('@') {
        return parse_word(word).map(|word| Parsed::Entry(word, None));
    }
    if let Some(name) = line.strip_prefix('!') {
        let names = Transform::ALL.map(Transform::name).join(", ");
        return Transform::named(name.trim()).map(|t| Parsed::Entry(Kind::Transform(t), None)).ok_or(format!("no transform \"{}\" (there are {names})", name.trim()));
    }
    let (from, to) = split_rule(line)?;
    let rule = Rule::new(&from, &to)?;
    Ok(Parsed::Entry(Kind::Rule { from, to }, Some(rule)))
}

/// A rule line's two sides as the file keeps them: a side in double quotes is kept quoted (with `\"` and `\\`
/// its escapes), a `~` pattern is `~ ` and the pattern, and any other side is its text, the words apart by one space.
fn split_rule(line: &str) -> Result<(String, String), String> {
    let (from, rest) = match line.strip_prefix('"') {
        Some(quoted) => {
            let (text, after) = rule::parse_quoted(quoted)?;
            let rest = after.trim_start().strip_prefix("=>").ok_or("a quoted match needs => right after its closing quote")?;
            if text.is_empty() {
                return Err("a quoted match needs text".into());
            }
            (rule::quote(&text), rest)
        }
        None => {
            let (from, rest) = line.split_once("=>").ok_or("not a rule (words => replacement), @ word, ! transform or [App]")?;
            let from = match from.trim().strip_prefix('~') {
                Some(pattern) if pattern.trim().is_empty() => return Err("a ~ rule needs a pattern after the ~".into()),
                Some(pattern) => format!("~ {}", pattern.trim()),
                None => from.split_whitespace().collect::<Vec<_>>().join(" "),
            };
            if from.is_empty() {
                return Err("a rule needs words before =>".into());
            }
            (from, rest)
        }
    };
    let rest = rest.trim();
    let to = match rest.strip_prefix('"') {
        Some(quoted) => {
            let (text, after) = rule::parse_quoted(quoted)?;
            if !after.trim().is_empty() {
                return Err("a quoted replacement can't have text after its closing quote".into());
            }
            if text.is_empty() { text } else { rule::quote(&text) }
        }
        None => rest.to_owned(),
    };
    Ok((from, to))
}

/// An `@` line's word, and its strength if one follows it (`:2.5`; 0.2.6's `:stronger` and `:weaker` read as
/// the strengths they gave).
fn parse_word(text: &str) -> Result<Kind, String> {
    let text = text.trim();
    let (before, last) = text.rsplit_once(char::is_whitespace).map_or(("", text), |(before, last)| (before.trim(), last));
    let (word, strength) = match last.strip_prefix(':') {
        Some(given) => {
            let strength = match given.to_ascii_lowercase().as_str() {
                "stronger" => Some(2.5),
                "weaker" => Some(1.0),
                number => read_strength(number),
            };
            (before, Some(strength.ok_or(format!("\"{last}\" isn't a strength: give a number above 0, up to 10, like :2.5"))?))
        }
        None => (text, None),
    };
    if word.is_empty() { Err("@ needs a word after it".into()) } else { Ok(Kind::Word { word: word.to_owned(), strength }) }
}

/// The line up to a comment: a # at its start, or a # with spaces around it and text after it. A # ending
/// the line is text, so `hashtag => #` swaps rather than deletes.
pub(crate) fn without_comment(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    (1..line.len()).find(|&at| starts_comment(line, at)).map_or(line, |at| &line[..at])
}

/// Whether the byte at `at` (after the first) starts a comment: see [`without_comment`].
fn starts_comment(line: &str, at: usize) -> bool {
    let bytes = line.as_bytes();
    bytes[at] == b'#' && bytes[at - 1].is_ascii_whitespace() && bytes.get(at + 1).is_some_and(u8::is_ascii_whitespace) && !line[at + 1..].trim().is_empty()
}

/// [`without_comment`] for a rule, whose quoted sides may hold a #. A quote opens a side only at the line's
/// start or right after the first `=>`, the one that separates the sides, so `say "x"` holds no quotes and
/// neither does a replacement like `prefix => "x` after it.
fn rule_without_comment(line: &str) -> &str {
    if line.trim_start().starts_with('#') {
        return "";
    }
    let (mut quoted, mut side_start, mut escaped, mut separated) = (false, true, false, false);
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if quoted {
            (quoted, escaped) = (escaped || c != '"', !escaped && c == '\\');
        } else if c == '"' && side_start {
            (quoted, side_start) = (true, false);
        } else if c == '=' && !separated && chars.peek().is_some_and(|&(_, next)| next == '>') {
            chars.next();
            (side_start, separated) = (true, true);
        } else if at > 0 && starts_comment(line, at) {
            return &line[..at];
        } else if !c.is_whitespace() {
            side_start = false;
        }
    }
    line
}

/// `text` with every match of `swaps` replaced, trying them in order at each place a match may start: a
/// word's start for whole-word rules, anywhere for quoted text and patterns. A deletion also takes a comma
/// right after the words and the spaces after them, or the spaces and a comma before them when the line
/// ends or punctuation follows. A space a replacement adds is dropped where one is already there or the line
/// ends. With `capitals`, a match that is the capitalised start of a sentence keeps the capital: on a
/// replacement written all in lowercase, or after a deletion on the next word.
fn replace(text: &str, swaps: &[&Rule], capitals: bool) -> String {
    let text: Vec<char> = text.chars().collect();
    let mut searches: Vec<rule::Search> = swaps.iter().map(|swap| swap.search(&text)).collect();
    let mut replaced = String::with_capacity(text.len());
    // A deleted sentence start's capital, still to go on the next word.
    let mut capital_owed = false;
    let mut at = 0;
    while at < text.len() {
        let starts_word = at == 0 || !in_word(&text, at - 1);
        let found = swaps.iter().zip(&mut searches).filter(|(swap, _)| starts_word || !swap.whole_words()).find_map(|(swap, search)| swap.match_at(&text, at, search));
        if let Some((end, to)) = found {
            let capital = capital_owed || (capitals && text[at].is_uppercase() && starts_sentence(&replaced));
            let took_space_before = text[at].is_whitespace();
            at = end;
            if to.is_empty() {
                at += usize::from(text.get(at) == Some(&','));
                at += text[at..].iter().take_while(|c| c.is_whitespace()).count();
                if text.get(at).is_none_or(|&c| closes(c)) {
                    replaced.truncate(replaced.trim_end().trim_end_matches(',').trim_end().len());
                } else if took_space_before && !replaced.is_empty() && !replaced.ends_with(char::is_whitespace) {
                    // The match took the space before it, so the words either side of it still need one.
                    replaced.push(' ');
                }
                capital_owed = capital;
            } else {
                let to = if replaced.is_empty() || replaced.ends_with(char::is_whitespace) { to.trim_start() } else { &to };
                let to = if text.get(at).is_none_or(|c| c.is_whitespace()) { to.trim_end() } else { to };
                match to.chars().next() {
                    Some(first) if capital && !to.chars().any(char::is_uppercase) => replaced.extend(first.to_uppercase().chain(to.chars().skip(1))),
                    _ => replaced.push_str(to),
                }
                capital_owed = false;
            }
            continue;
        }
        let c = text[at];
        if capital_owed && c.is_alphanumeric() {
            replaced.extend(c.to_uppercase());
            capital_owed = false;
        } else {
            replaced.push(c);
        }
        at += 1;
    }
    replaced
}

/// Whether text following `before` starts a sentence: nothing but spaces comes before it, or a sentence's
/// end and a space.
fn starts_sentence(before: &str) -> bool {
    let trimmed = before.trim_end();
    trimmed.is_empty() || (trimmed.len() < before.len() && trimmed.ends_with(|c| SENTENCE_ENDS.contains(c)))
}

/// Punctuation that ends a sentence.
const SENTENCE_ENDS: &str = ".!?…。！？";

/// Whether `c` ends a sentence or a clause: no space belongs before it.
fn closes(c: char) -> bool {
    SENTENCE_ENDS.contains(c) || ",;:、".contains(c)
}

/// Whether the character at `at` is part of a word: a letter or digit, or an apostrophe inside a word ("don't").
pub(crate) fn in_word(text: &[char], at: usize) -> bool {
    let Some(&c) = text.get(at) else { return false };
    let letter = |at: Option<usize>| at.and_then(|at| text.get(at)).is_some_and(|c| c.is_alphanumeric());
    c.is_alphanumeric() || (matches!(c, '\'' | '’') && letter(at.checked_sub(1)) && letter(Some(at + 1)))
}

fn same_letter(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

/// The word rules in use, shared by the decoder and the panel: the file as last read, and the settings.
pub struct WordBook {
    path: PathBuf,
    state: Mutex<Loaded>,
}

#[derive(Default)]
struct Loaded {
    words: Arc<Words>,
    settings: WordSettings,
    watch: FileWatch,
}

impl Default for WordBook {
    fn default() -> Self {
        Self::at(path())
    }
}

impl WordBook {
    /// The rules kept in the file at `path`, read on the first [`WordBook::refresh`].
    pub fn at(path: PathBuf) -> Self {
        Self { path, state: Mutex::default() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the file again if it changed, looking at most once a second; returns whether it was read.
    pub fn refresh(&self) -> bool {
        let mut state = self.state.lock().unwrap();
        if !state.watch.changed(&self.path) {
            return false;
        }
        state.words = Arc::new(self.read(&state.words));
        true
    }

    /// The rules as last read.
    pub fn words(&self) -> Arc<Words> {
        self.state.lock().unwrap().words.clone()
    }

    pub fn settings(&self) -> WordSettings {
        self.state.lock().unwrap().settings
    }

    pub fn set_settings(&self, settings: WordSettings) {
        self.state.lock().unwrap().settings = settings;
    }

    /// The words the model listens for: the `@` words while the setting is on.
    pub fn hotwords(&self) -> Vec<Hotword> {
        let state = self.state.lock().unwrap();
        if !state.settings.hotwords {
            return Vec::new();
        }
        state.words.hotwords(state.settings.strength)
    }

    /// `text` as it reaches `output` for the app labelled `app`; see [`Words::apply`].
    pub fn apply(&self, text: &str, app: &str, output: Output) -> String {
        let state = self.state.lock().unwrap();
        state.words.apply(text, app, output, &state.settings)
    }

    /// A caption on its way to dictation; see [`Words::apply_to_caption`].
    pub fn apply_to_caption(&self, text: &str, app: &str) -> String {
        let state = self.state.lock().unwrap();
        state.words.apply_to_caption(text, app, &state.settings)
    }

    /// Adds a rule; see [`Words::add_rule`]. Saved at once.
    pub fn add_rule(&self, from: &str, to: &str, app: Option<&str>) -> io::Result<()> {
        self.edit(|words| words.add_rule(from, to, app))
    }

    /// What dictating `said` does in `app`; see [`Words::plan`].
    pub fn plan(&self, said: &[String], app: &str) -> Vec<Step> {
        let state = self.state.lock().unwrap();
        state.words.plan(said, app, &state.settings)
    }

    /// Adds a voice action; see [`Words::add_action`]. Saved at once.
    pub fn add_action(&self, action: &Action, app: Option<&str>) -> io::Result<()> {
        self.edit(|words| words.add_action(action, app))
    }

    /// Adds a word to listen for; see [`Words::add_word`]. Saved at once.
    pub fn add_word(&self, word: &str) -> io::Result<()> {
        self.edit(|words| words.add_word(word))
    }

    /// Changes how strongly a word is listened for; see [`Words::set_strength`]. Saved at once.
    pub fn set_strength(&self, entry: &Entry, strength: Option<f32>) -> io::Result<()> {
        self.edit(|words| if words.set_strength(entry, strength) { Ok(()) } else { Err("That word is no longer in the file".into()) })
    }

    /// Removes an entry; see [`Words::remove`]. Saved at once.
    pub fn remove(&self, entry: &Entry) -> io::Result<()> {
        self.edit(|words| if words.remove(entry) { Ok(()) } else { Err("That entry is no longer in the file".into()) })
    }

    /// Creates the file with a short commented header if it is missing; returns its path, for opening it.
    pub fn create(&self) -> io::Result<&Path> {
        if !self.path.exists() {
            self.write(Words::parse(HEADER), &mut self.state.lock().unwrap())?;
        }
        Ok(&self.path)
    }

    /// Changes the file as it is on disk now, writing it in one step.
    fn edit(&self, change: impl FnOnce(&mut Words) -> Result<(), String>) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut words = if self.path.exists() { self.read(&state.words) } else { Words::parse(HEADER) };
        change(&mut words).map_err(io::Error::other)?;
        self.write(words, &mut state)
    }

    fn write(&self, words: Words, state: &mut Loaded) -> io::Result<()> {
        if let Some(folder) = self.path.parent() {
            fs::create_dir_all(folder)?;
        }
        transcripts::replace(&self.path, &words.to_text())?;
        state.watch.wrote(&self.path);
        state.words = Arc::new(words);
        Ok(())
    }

    /// The file's rules, logging the lines skipped; a missing or unreadable file has none.
    fn read(&self, before: &Words) -> Words {
        let words = Words::parse_after(&fs::read_to_string(&self.path).unwrap_or_default(), before);
        for (line, why) in &words.skipped {
            log::write(format!("words.txt line {line} skipped: {why}"));
        }
        words
    }
}

/// Where `words.txt` is.
pub fn path() -> PathBuf {
    paths::data_dir().join("words.txt")
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: WordSettings = WordSettings { rules: Scope::Both, transforms: Scope::Both, hotwords: true, strength: DEFAULT_STRENGTH, capitals: true };

    fn run(file: &str, text: &str, app: &str) -> String {
        Words::parse(file).apply(text, app, Output::Captions, &BOTH)
    }

    fn plan_text(file: &str, said: &[&str], app: &str) -> Vec<String> {
        let said: Vec<String> = said.iter().map(|line| line.to_string()).collect();
        let steps = Words::parse(file).plan(&said, app, &BOTH);
        steps.into_iter().map(|step| match step { Step::Paste(text) => text.reveal().to_owned(), Step::Press(_) => "<press>".into() }).collect()
    }

    #[test]
    fn a_snippet_line_is_spaced_from_text_after_it_only() {
        let file = "> sig => paste Regards\n";
        assert_eq!(plan_text(file, &["sig", "thanks"], ""), ["Regards thanks "]);
        assert_eq!(plan_text(file, &["thanks", "sig"], ""), ["thanks Regards"]);
        assert_eq!(plan_text(file, &["sig"], ""), ["Regards"]);
    }

    #[test]
    fn an_apps_action_beats_everywheres_whole_line_action() {
        let file = "> save => press ctrl+s\n> done => paste D\n[Discord]\n> save => paste X\n> done => press ctrl+d\n";
        assert_eq!(plan_text(file, &["save"], "Discord"), ["X"]);
        assert_eq!(plan_text(file, &["done"], "Discord"), ["<press>"]);
        assert_eq!(plan_text(file, &["save"], "Notepad"), ["<press>"]);
    }

    #[test]
    fn the_file_reads_comments_sections_and_skips_bad_lines() {
        let words = Words::parse(
            "# Kiku\nkicku => Kiku   # a comment\n@ Tannhauser\n! no-trailing-punctuation\nnonsense\n! shout\n[Discord]\ngg => good game\n! Capitalize\n[]\nC sharp => C#\n=> nothing\n",
        );
        let kinds: Vec<(Option<&str>, &Kind)> = words.entries().iter().map(|e| (e.section.as_deref(), &e.kind)).collect();
        let rule = |from: &str, to: &str| Kind::Rule { from: from.into(), to: to.into() };
        assert_eq!(
            kinds,
            [
                (None, &rule("kicku", "Kiku")),
                (None, &Kind::Word { word: "Tannhauser".into(), strength: None }),
                (None, &Kind::Transform(Transform::NoTrailingPunctuation)),
                (Some("Discord"), &rule("gg", "good game")),
                (Some("Discord"), &Kind::Transform(Transform::Capitalise)),
                (Some("Discord"), &rule("C sharp", "C#")),
            ]
        );
        assert_eq!(words.skipped.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [5, 6, 10, 12]);
        assert_eq!(words.hotwords(DEFAULT_STRENGTH), [Hotword { text: "Tannhauser".into(), boost: 1.5 }]);
    }

    #[test]
    fn hotwords_have_their_own_strength_or_the_one_settings_give() {
        let file = "@ Kiku\n@ Lull :2.8  # my app\n@ Re:Zero :0.75\n@ old :stronger\n@ lol :loud\n@ :2\n@ x :0\n@ y :11\n";
        let words = Words::parse(file);
        assert_eq!(words.skipped.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [5, 6, 7, 8]);
        let boosts = |strength| words.hotwords(strength).into_iter().map(|word| (word.text, word.boost)).collect::<Vec<_>>();
        let expected = |boosts: [f32; 4]| ["Kiku", "Lull", "Re:Zero", "old"].into_iter().map(String::from).zip(boosts).collect::<Vec<_>>();
        assert_eq!(boosts(1.5), expected([1.5, 2.8, 0.75, 2.5]));
        assert_eq!(boosts(3.2), expected([3.2, 2.8, 0.75, 2.5]), "settings move only the words without their own");
    }

    #[test]
    fn a_words_strength_is_changed_in_place() {
        let mut words = Words::parse("# mine\n@ Lull  # my app\nkicku => Kiku\n");
        let lull = words.entries()[0].clone();
        assert!(words.set_strength(&lull, Some(2.8000002)));
        assert_eq!(words.to_text(), "# mine\n@ Lull :2.8  # my app\nkicku => Kiku\n");
        assert_eq!(words.hotwords(1.5)[0].boost, 2.8);
        let lull = words.entries()[0].clone();
        assert!(words.set_strength(&lull, None));
        assert_eq!(words.to_text(), "# mine\n@ Lull  # my app\nkicku => Kiku\n");
        assert!(!words.set_strength(&words.entries()[1].clone(), Some(2.0)), "a rule has no strength");
    }

    #[test]
    fn rules_match_whole_words_in_any_case_with_punctuation_beside_them() {
        let file = "kicku => Kiku\ncat => dog\n";
        assert_eq!(run(file, "KICKU, is it kicku?", ""), "Kiku, is it Kiku?");
        assert_eq!(run(file, "concatenate the cat's cat.", ""), "concatenate the cat's dog.");
        assert_eq!(run(file, "\"cat\" (cat)", ""), "\"dog\" (dog)");
    }

    #[test]
    fn phrases_match_across_spaces_and_the_longest_rule_wins() {
        let file = "new => old\nnew york => NYC\nnew york city => the city\n";
        assert_eq!(run(file, "New  York is new; New York City too", ""), "NYC is old; the city too");
        assert_eq!(run(file, "new, york", ""), "old, york");
    }

    #[test]
    fn rules_use_the_output_as_written_and_can_delete() {
        let file = "um =>\nheart => ❤️\n";
        assert_eq!(run(file, "Um, I think, um, it's my heart um", ""), "I think, it's my ❤️");
    }

    // The approved word-rules plan, part 1: a lone # ended up read as a comment, so the rule deleted.
    #[test]
    fn a_hash_ending_a_rule_is_its_replacement_and_a_hash_before_text_a_comment() {
        let file = "hashtag => #\nkicku => Kiku   # a comment\n";
        assert_eq!(run(file, "use hashtag kicku", ""), "use # Kiku");
    }

    // The approved word-rules plan, part 1: "I think um." became "I think .".
    #[test]
    fn a_deletion_leaves_no_space_or_comma_before_punctuation() {
        let file = "um =>\n";
        assert_eq!(run(file, "I think um.", ""), "I think.");
        assert_eq!(run(file, "Is it, um?", ""), "Is it?");
        assert_eq!(run(file, "so um , right um !", ""), "so, right!");
        assert_eq!(run(file, "well, um", ""), "well");
    }

    // The approved word-rules plan, part 1, with the captain's "what if we add a boolean for this": a swap or
    // deletion at a capitalised sentence start lost the capital.
    #[test]
    fn a_rule_at_a_capitalised_sentence_start_keeps_the_capital_while_the_setting_is_on() {
        let file = "um =>\ncolour => color\niphone => iPhone\n";
        assert_eq!(run(file, "Um, so we start", ""), "So we start");
        assert_eq!(run(file, "Colour is fine. Colour too! Um, um, colour", ""), "Color is fine. Color too! Color");
        assert_eq!(run(file, "Hello. Um, 3 days", ""), "Hello. 3 days");
        assert_eq!(run(file, "Iphone is here", ""), "iPhone is here", "a replacement with capitals of its own is kept as written");
        assert_eq!(run(file, "I like Colour", ""), "I like color", "mid-sentence the replacement is as written");
        assert_eq!(run(file, "colour is fine. um, so", ""), "color is fine. so", "the heard text had no capital to keep");
        let off = WordSettings { capitals: false, ..BOTH };
        let words = Words::parse(file);
        assert_eq!(words.apply("Um, so we start", "", Output::Captions, &off), "so we start");
        assert_eq!(words.apply("Colour is fine", "", Output::Captions, &off), "color is fine");
    }

    // The approved word-rules plan, part 1: a second rule for the same words was silently ignored.
    #[test]
    fn a_second_rule_for_the_same_words_is_skipped_naming_the_first() {
        let mut words = Words::parse("cat => dog\nCAT  => mouse\n[Discord]\ncat => bird\n[discord]\ncat => fish\n");
        let skipped = |line: usize, first: usize| (line, format!("these words already have a rule on line {first}"));
        assert_eq!(words.skipped, [skipped(2, 1), skipped(6, 4)]);
        assert_eq!(words.apply("the cat", "", Output::Captions, &BOTH), "the dog");
        assert_eq!(words.add_rule("Cat", "lion", None), Err("Those words already have a rule".to_owned()));
        assert_eq!(words.add_rule("cat", "lion", Some("DISCORD")), Err("Those words already have a rule".to_owned()));
        words.add_rule("cat", "lion", Some("Slack")).unwrap();
    }

    #[test]
    fn global_entries_run_before_the_apps_and_rules_before_transforms() {
        let file = "! capitalise\nbrb => be right back.\n[Discord]\nback => there\n! no-trailing-punctuation\n[You]\n! lowercase\n";
        assert_eq!(run(file, "brb", "discord"), "Be right there");
        assert_eq!(run(file, "brb", "Spotify"), "Be right back.");
        assert_eq!(run(file, "BRB", "You"), "be right back.");
    }

    #[test]
    fn transforms_change_the_whole_line() {
        assert_eq!(Transform::Lowercase.apply("Hello THERE"), "hello there");
        assert_eq!(Transform::NoTrailingPunctuation.apply("Really?! "), "Really");
        assert_eq!(Transform::NoTrailingPunctuation.apply("\"Quoted.\""), "\"Quoted.\"");
        assert_eq!(Transform::Capitalise.apply("¿qué tal?"), "¿Qué tal?");
    }

    #[test]
    fn settings_choose_where_rules_and_transforms_apply() {
        let words = Words::parse("kicku => Kiku\n! lowercase\n");
        let defaults = WordSettings::default();
        assert_eq!(words.apply("Hi kicku", "", Output::Captions, &defaults), "Hi Kiku");
        assert_eq!(words.apply("Hi kicku", "", Output::Dictation, &defaults), "hi kiku");
        let captions_only = WordSettings { rules: Scope::Captions, transforms: Scope::Captions, ..defaults };
        assert_eq!(words.apply("Hi kicku", "", Output::Dictation, &captions_only), "Hi kicku");
        // A caption pasted by dictation had the rules already, so only the lowercase is left to do.
        assert_eq!(words.apply_to_caption("Hi Kiku", "", &defaults), "hi kiku");
        assert_eq!(words.apply_to_caption("Hi kicku", "", &captions_only), "Hi kicku");

        let mut read = WordSettings::default();
        let changed = WordSettings { rules: Scope::Dictation, transforms: Scope::Both, hotwords: false, strength: 3.2, capitals: false };
        for line in changed.to_settings().lines().chain(["words.rules = loud", "words.other = both"]) {
            let (key, value) = line.split_once(" = ").unwrap();
            read.apply_setting(key, value);
        }
        assert_eq!(read, changed);
        read.apply_setting("words.strength", "strong");
        assert_eq!(read.strength, 2.5);
    }

    #[test]
    fn the_preview_shows_each_app_whose_section_changes_the_text() {
        let words = Words::parse("kicku => Kiku\n[Discord]\ngg => good game\n[Spotify]\n! lowercase\n");
        let preview = words.preview("gg kicku", &WordSettings::default());
        let expected = [("Captions", "gg Kiku"), ("Captions in Discord", "good game Kiku"), ("Dictation", "gg Kiku"), ("Dictation in Discord", "good game Kiku"), ("Dictation in Spotify", "gg kiku")];
        assert_eq!(preview, expected.map(|(label, text)| (label.to_owned(), text.to_owned())));
    }

    #[test]
    fn edits_keep_comments_and_order() {
        let mut words = Words::parse("# mine\nkicku => Kiku\n\n[Discord]\ngg => good game\n\n# later\n");
        words.add_rule("lol", "😂", Some("discord")).unwrap();
        words.add_rule("um", "", None).unwrap();
        words.add_word("Tannhauser").unwrap();
        words.add_word("tannhauser").unwrap();
        words.add_rule("hi", "hello", Some("Slack")).unwrap();
        assert_eq!(
            words.to_text(),
            "# mine\nkicku => Kiku\num =>\n@ Tannhauser\n\n[Discord]\ngg => good game\nlol => 😂\n\n# later\n\n[Slack]\nhi => hello\n"
        );
        let gg = words.entries().iter().find(|e| matches!(&e.kind, Kind::Rule { from, .. } if from == "gg")).unwrap().clone();
        assert!(words.remove(&gg));
        assert!(!words.remove(&gg));
        assert!(!words.to_text().contains("gg"));
        assert!(words.add_rule(" ", "c", None).is_err());
    }

    // The approved word-rules plan, part 2: Add_rule quotes text instead of refusing it.
    #[test]
    fn add_rule_quotes_what_the_file_would_read_as_something_else() {
        let mut words = Words::default();
        for (from, to) in [("a => b", "c"), ("@who", "! x"), ("say \"hi\"", "\"hi\""), ("$", " $"), ("hashtag", "#"), ("C#", "C sharp"), ("~ tilde", "x"), ("{n} kg", "{n} kilos"), ("kicku", "Kiku  # not a comment")] {
            words.add_rule(from, to, None).unwrap();
        }
        assert_eq!(
            words.to_text(),
            "\"a => b\" => c\n\"@who\" => ! x\nsay \"hi\" => \"\\\"hi\\\"\"\n$ => \" $\"\nhashtag => #\nC# => C sharp\n\"~ tilde\" => x\n\"{n} kg\" => \"{n} kilos\"\nkicku => \"Kiku  # not a comment\"\n"
        );
        assert!(words.skipped.is_empty(), "{:?}", words.skipped);
        let reread = Words::parse(&words.to_text());
        assert_eq!(reread.entries().len(), 9);
        assert_eq!(words.add_rule("A  =>  B", "d", None), Err("Those words already have a rule".to_owned()));
        assert_eq!(run(&words.to_text(), "so a => b, {n} kg", ""), "so c, {n} kilos");
    }

    // The approved word-rules plan, part 2: "$" => " $" turns say$300 into say $300.
    #[test]
    fn quoted_words_match_exact_characters_anywhere_and_a_quoted_space_is_not_doubled() {
        let file = "\"$\" => \" $\"\n";
        assert_eq!(run(file, "say$300 and pay $5, then $7 or cost$", ""), "say $300 and pay $5, then $7 or cost $");
        assert_eq!(run("\"hashtag \" => \"#\"\n", "use Hashtag kiku", ""), "use #kiku");
        assert_eq!(run("\"colo\" => \"colou\"\n", "see COLOR and discolored", ""), "see colouR and discoloured", "any case, inside words, replacement as written");
        assert_eq!(run("\"a  b\" => x\n", "a b, a  b", ""), "a b, x", "quoted spaces are exact");
    }

    // The approved word-rules plan, part 2: quoted text on the right keeps its spaces and #.
    #[test]
    fn a_quoted_replacement_keeps_its_hash_and_a_quoted_match_its_hash_too() {
        let file = "tag => \"# \"   # a comment\n\"a # b\" => \"c # d\"  # another\n";
        let words = Words::parse(file);
        assert!(words.skipped.is_empty(), "{:?}", words.skipped);
        assert_eq!(run(file, "a tag here", ""), "a # here");
        assert_eq!(run(file, "see a # b now", ""), "see c # d now");
    }

    // The approved word-rules plan, part 2: unquoted rules behave exactly as before.
    #[test]
    fn plain_rules_still_leave_words_with_symbols_alone() {
        let file = "& => and\nrock => stone\ncat => dog\n";
        assert_eq!(run(file, "rock & roll and R&D, rocks, bobcat cat", ""), "stone and roll and R&D, rocks, bobcat dog");
    }

    // The approved word-rules plan, part 2, number slots: {n} percent => {n}%.
    #[test]
    fn a_number_slot_carries_the_number_to_the_replacement() {
        let file = "{n} percent => {n}%\n{n} dollars => ${n}\n";
        assert_eq!(run(file, "about 40 percent, 2.5 percent. It was 3,000 dollars", ""), "about 40%, 2.5%. It was $3,000");
        assert_eq!(run(file, "a40 percent and 40 percentage and forty percent", ""), "a40 percent and 40 percentage and forty percent");
        assert_eq!(run(file, "3. percent", ""), "3. percent");
    }

    #[test]
    fn a_slot_in_the_replacement_needs_one_in_the_words() {
        let words = Words::parse("percent => {n}%\n{n} {n} => x\n{a}{b} => x\n{n} kg => {m} kg\ngood => fine {n\n");
        assert_eq!(words.skipped.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(words.skipped[0].1, "{n} is in the replacement but not in the words before =>");
        assert_eq!(words.apply("good", "", Output::Captions, &BOTH), "fine {n");
    }

    // The captain's request on the approved word-rules plan: "go full patterns while retaining ease of use".
    #[test]
    fn a_tilde_line_is_a_pattern_with_captures_tried_after_the_other_rules() {
        let file = "~ (\\d+) by (\\d+) => $2×$1\n~ colou?r => hue\ncolor => shade\n";
        assert_eq!(run(file, "3 BY 4 and Colour, color", ""), "4×3 and hue, shade");
        assert_eq!(run("~ (?-i)ok => fine\n", "ok OK", ""), "fine OK");
        assert_eq!(run("~ ^(\\w+), um => $1\n", "so, um um", ""), "so um");
        assert_eq!(run("~ (?<h>\\w+)@(?<d>\\w+) => ${d} at ${h}\n", "me@home x@y", ""), "home at me y at x");
        assert_eq!(run("~ x* => y\n", "abc", ""), "abc", "a match of nothing changes nothing");
        assert_eq!(run("~ \\s*,\\s*um => \"\"\n", "so , um right", ""), "so right");
    }

    #[test]
    fn a_pattern_that_does_not_compile_is_skipped_with_its_reason() {
        let words = Words::parse("~ (open => x\n~ => x\n~ a => b\n");
        assert_eq!(words.skipped.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [1, 2]);
        assert!(words.skipped[0].1.starts_with("the pattern after ~ doesn't work"), "{}", words.skipped[0].1);
        assert_eq!(words.apply("a", "", Output::Captions, &BOTH), "b");
    }

    #[test]
    fn quoted_and_pattern_rules_are_read_or_skipped_like_other_lines() {
        let words = Words::parse("\"open => x\n\"a\" b => c\n\"\" => c\n\"a\" => \"b\" c\n\"$\" => 1\n\"$\" => 2\n~ q => 1\n~  q => 2\n");
        assert_eq!(words.skipped.iter().map(|(line, _)| *line).collect::<Vec<_>>(), [1, 2, 3, 4, 6, 8]);
        assert_eq!(words.skipped[4].1, "these words already have a rule on line 5");
    }

    #[test]
    fn a_quoted_deletion_takes_what_a_deletion_takes() {
        assert_eq!(run("\"-\" =>\n", "so - yes - . now-", ""), "so yes. now");
    }

    #[test]
    fn a_rule_added_to_a_file_with_only_sections_goes_before_them() {
        let mut words = Words::parse("[Discord]\ngg => good game\n");
        words.add_rule("kicku", "Kiku", None).unwrap();
        assert_eq!(words.to_text(), "kicku => Kiku\n\n[Discord]\ngg => good game\n");
        assert_eq!(words.entries()[0].section, None);
    }

    #[test]
    fn the_book_writes_the_file_and_reads_changes() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-words/words.txt");
        let _ = fs::remove_file(&path);
        let book = WordBook::at(path.clone());
        assert!(book.refresh());
        assert!(book.words().entries().is_empty());
        book.add_rule("kicku", "Kiku", None).unwrap();
        assert!(fs::read_to_string(&path).unwrap().starts_with("# Kiku's word rules"));
        assert_eq!(book.apply("kicku", "", Output::Captions), "Kiku");
        book.remove(&book.words().entries()[0].clone()).unwrap();
        assert_eq!(book.apply("kicku", "", Output::Captions), "kicku");

        book.add_word("Tannhauser").unwrap();
        assert_eq!(book.hotwords(), [Hotword { text: "Tannhauser".into(), boost: 1.5 }]);
        book.set_settings(WordSettings { hotwords: false, ..book.settings() });
        assert!(book.hotwords().is_empty(), "the setting turns listening off");
    }

    // The review of the approved word-rules plan, part 2: a pattern kept running over text an earlier rule took.
    #[test]
    fn a_pattern_searches_on_from_where_a_stronger_rule_stopped() {
        let file = "hello => hi\n~ \\w+ (?:cat|dog) => pet\n";
        assert_eq!(run(file, "hello cat dog", ""), "hi pet");
    }

    // The review of the approved word-rules plan, part 2: \d and \D are different patterns.
    #[test]
    fn two_patterns_are_duplicates_only_when_written_the_same() {
        let words = Words::parse("~ \\d => n\n~ \\D => x\n~ \\d => again\n");
        assert_eq!(words.skipped, [(3, "this pattern already has a rule on line 1".to_owned())]);
        assert_eq!(words.apply("a1", "", Output::Captions, &BOTH), "xn");
    }

    // The review of the approved word-rules plan, part 2: quote-aware reading belongs to rules only.
    #[test]
    fn a_quoted_hash_is_text_in_a_rule_after_any_space_and_other_lines_read_as_before() {
        let words = Words::parse("kicku =>\u{a0}\"a # b\" # c\n@ say \"a # b\" :2\n[Disc \"x\" # y]\n");
        assert_eq!(words.entries()[0].kind, Kind::Rule { from: "kicku".into(), to: "\"a # b\"".into() });
        assert_eq!(words.entries()[1].kind, Kind::Word { word: "say \"a".into(), strength: None });
        assert_eq!(words.skipped, [(3, "a section needs a closing ]".to_owned())]);
        assert_eq!(words.apply("kicku", "", Output::Captions, &BOTH), "a # b");
        let mut words = Words::parse("@ Lull  # my app\n");
        let lull = words.entries()[0].clone();
        assert!(words.set_strength(&lull, Some(2.0)));
        assert_eq!(words.to_text(), "@ Lull :2  # my app\n");
    }

    // The review of the approved word-rules plan, part 2: Fix a mistake keeps the spaces typed at the ends.
    #[test]
    fn add_rule_keeps_spaces_at_the_ends_of_either_side_and_the_book_reloads_them() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-words/edge-spaces.txt");
        let _ = fs::remove_file(&path);
        let book = WordBook::at(path.clone());
        book.add_rule("a", " b ", None).unwrap();
        book.add_rule("hashtag ", "#", None).unwrap();
        book.add_rule(" um ", "", None).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().lines().skip_while(|line| line.starts_with('#')).collect::<Vec<_>>(), ["a => \" b \"", "\"hashtag \" => #", "\" um \" =>"]);
        let reread = WordBook::at(path);
        assert!(reread.refresh());
        assert!(reread.words().skipped.is_empty());
        assert_eq!(reread.apply("a, use hashtag kiku and I um think", "", Output::Captions), "b , use #kiku and I think");
    }

    // The review of the approved word-rules plan, part 2: braces in a quoted replacement are text when the match has no slot.
    #[test]
    fn a_quoted_brace_replacement_leaves_the_match_whole_words() {
        let mut words = Words::default();
        words.add_rule("name", "{label}", None).unwrap();
        assert_eq!(words.to_text(), "name => \"{label}\"\n");
        assert_eq!(words.apply("rename my name", "", Output::Captions, &BOTH), "rename my {label}");
        assert_eq!(Words::parse("percent => {n}%\n").skipped.len(), 1, "unquoted, a slot with no match is still skipped");
    }

    // The review of the approved word-rules plan, part 2: the longer rule wins, and a fixed one wins a tie.
    #[test]
    fn rules_are_tried_by_what_they_find_and_a_fixed_rule_wins_a_tie_with_a_slot() {
        let file = "{n} percent => slot\n1 percent => fixed\nab => short\n\"ab!\" => long\n";
        assert_eq!(run(file, "1 percent, 2 percent", ""), "fixed, slot");
        assert_eq!(run(file, "ab! ab", ""), "long short");
    }

    // The review of the approved word-rules plan, part 2: a number slot starts a number, not its middle.
    #[test]
    fn a_number_slot_does_not_start_inside_a_number() {
        let file = "{n} dollars => ${n}\n";
        assert_eq!(run(file, "ABC3.5 dollars, 1,000.5 dollars, 3.5 dollars", ""), "ABC3.5 dollars, $1,000.5, $3.5");
    }

    // The review of the approved word-rules plan, part 2: a plain rule's second arrow starts no quoted side.
    #[test]
    fn a_second_arrow_in_a_plain_rule_is_text_and_cannot_output_a_comment() {
        let words = Words::parse("tag => prefix => \"x # note\nhi => \"a # b\" # comment\n");
        assert!(words.skipped.is_empty(), "{:?}", words.skipped);
        assert_eq!(words.entries()[0].kind, Kind::Rule { from: "tag".into(), to: "prefix => \"x".into() });
        assert_eq!(words.apply("tag hi", "", Output::Captions, &BOTH), "prefix => \"x a # b");
    }

    // The review of the approved word-rules plan, part 2: an addition compiles itself, never the rest of the file.
    #[test]
    fn adding_removing_and_reading_again_compile_only_what_changed() {
        use rule::COMPILED;
        let mut words = Words::parse("~ a+ => x\n~ b+ => y\n[Discord]\n~ c+ => z\nhello => hi\n");
        let built = || COMPILED.with(|count| count.replace(0));
        built();
        words.add_rule("cat", "dog", None).unwrap();
        assert_eq!(built(), 1, "one rule compiled to check the new line, none again for the others");
        words.add_rule("cat", "dog", Some("Slack")).unwrap();
        assert_eq!(built(), 1, "also into a section made at the end");
        words.add_action(&Action::press("select all", "ctrl+a").unwrap(), Some("Discord")).unwrap();
        words.add_word("Kiku").unwrap();
        assert_eq!(built(), 0);
        let hello = words.entries().iter().find(|e| matches!(&e.kind, Kind::Rule { from, .. } if from == "hello")).unwrap().clone();
        assert!(words.remove(&hello));
        assert_eq!(built(), 0);
        assert_eq!(words.apply("aaa cat", "", Output::Captions, &BOTH), "x dog");
    }

    // The review of the approved word-rules plan, part 2: editing through the book compiles only the new or changed lines.
    #[test]
    fn the_word_book_compiles_only_the_lines_that_changed() {
        use rule::COMPILED;
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-words/compile-count.txt");
        let _ = fs::remove_file(&path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "~ a+ => x\n~ b+ => y\n[Discord]\n~ c+ => z\nhello => hi\n").unwrap();
        let book = WordBook::at(path.clone());
        assert!(book.refresh());
        let built = || COMPILED.with(|count| count.replace(0));
        assert_eq!(built(), 4, "a first read compiles every rule");
        book.add_rule("cat", "dog", None).unwrap();
        assert_eq!(built(), 1, "adding one rule compiles that rule only");
        book.add_rule("cat", "dog", Some("Slack")).unwrap();
        let hello = book.words().entries().iter().find(|e| matches!(&e.kind, Kind::Rule { from, .. } if from == "hello")).unwrap().clone();
        book.remove(&hello).unwrap();
        assert_eq!(built(), 1, "a second new rule compiles, a removal compiles nothing");
        assert_eq!(book.apply("aaa cat", "", Output::Captions), "x dog");
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("~ d+ => w\n");
        fs::write(&path, text).unwrap();
        book.state.lock().unwrap().watch = FileWatch::default();
        assert!(book.refresh());
        assert_eq!(built(), 1, "a file edited elsewhere keeps the rules of the lines it still has");
    }

    // The review of the approved word-rules plan, part 2: the instructions show \\ for a backslash.
    #[test]
    fn the_instructions_show_the_two_characters_that_write_a_backslash() {
        assert!(ASSISTANT_INSTRUCTIONS.contains(r#"write \" for a quote and \\ for a backslash"#));
    }
}
