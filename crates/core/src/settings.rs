//! Settings kept between runs, as `key = value` lines in `%APPDATA%\kiku\settings.txt`.

use std::{fs, path::PathBuf};

use crate::{
    macros::{BuiltinPhrases, CommandPolicy},
    dictation::DictationSettings,
    controls::{DEFAULT_KEEP_DAYS, THRESHOLD_MAX_DB, THRESHOLD_MIN_DB},
    catalog::{self, Choice},
    engine::Device,
    keybinds::Keybinds,
    paths,
    subtitles::SubtitleSettings,
    theme::Themes,
    transcripts,
    words::WordSettings,
};

/// The panel's background is never less opaque than this, in percent, so it still catches clicks.
pub const MIN_WINDOW_OPACITY: u8 = 10;
/// The panel's text is never less opaque than this, in percent, so it stays readable.
pub const MIN_TEXT_OPACITY: u8 = 25;

/// How see-through the panel is: its background and its text, in percent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Opacity {
    /// From [`MIN_WINDOW_OPACITY`] to 100.
    pub window: u8,
    /// From [`MIN_TEXT_OPACITY`] to 100.
    pub text: u8,
}

impl Default for Opacity {
    fn default() -> Self {
        Self { window: 100, text: 100 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub mic_threshold_db: f32,
    pub computer_threshold_db: f32,
    /// The model's id; it may name an imported model that is gone, which runs the default instead.
    pub model: String,
    pub device: Device,
    /// Every finished line is saved (auto), or only what the save buttons save (manual).
    pub auto_save: bool,
    /// In auto save mode, only your mic's lines.
    pub save_mic_only: bool,
    /// In auto save mode, saved lines are deleted after this many days; 0 keeps them forever.
    pub keep_days: u32,
    pub keybinds: Keybinds,
    /// The app's theme, and the Custom theme if one was made.
    pub themes: Themes,
    pub subtitles: SubtitleSettings,
    /// The panel folds an app to one row after it has been quiet this many minutes; 0 never does.
    pub auto_fold_minutes: u32,
    pub block_answer: BlockAnswer,
    pub your_lines: YourLines,
    /// How names show on lines: yours and the speakers' (`labels.you`, `labels.speakers`).
    pub labels: Labels,
    /// Apps blocked always, by name: never captured or captioned.
    pub blocked: Vec<String>,
    /// Apps, by name, that get every line you say.
    pub pinned: Vec<String>,
    /// Once a day, ask the update server whether a newer Kiku is out.
    pub check_updates: bool,
    /// The panel's opacity while it is unlocked.
    pub opacity: Opacity,
    /// The panel's opacity while it is locked and clicks pass through it; unsaved, it is `opacity`.
    pub locked_opacity: Opacity,
    /// No app is captioned, and the mic is heard only while dictating.
    pub dictation_only: bool,
    /// Tell voices apart in apps' audio: their lines get a speaker (`voices.apps`, default on).
    pub voices_apps: bool,
    /// Tell voices apart at your mic, which is "You" otherwise (`voices.mic`, default off).
    pub voices_mic: bool,
    /// Recognise speakers across apps, with one numbering, rather than in each app (`voices.recognise`, default each app).
    pub voices_across_apps: bool,
    /// Where word rules and transforms apply.
    pub words: WordSettings,
    /// Where the model runs: this PC, or the host in `engine_host`.
    pub engine_where: EngineWhere,
    /// The host's code as pasted; empty for none.
    pub engine_host: String,
    /// Whether this PC hosts its models for other computers.
    pub host_on: bool,
    /// Words that must start a line for a listening macro to run (`macros.wake`); empty is none.
    pub macros_wake: String,
    /// Whether macros may run programs, and from anywhere (`macros.run`, `macros.run_anywhere`; off).
    pub run_programs: CommandPolicy,
    /// The built-in phrases dictation hears (`macros.phrases`, the ones turned off; all on by default).
    pub mode_phrases: BuiltinPhrases,
    /// How the dictation key dictates, the release delay and the stop phrases (`dictation.*`).
    pub dictation: DictationSettings,
}

/// Where the model runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EngineWhere {
    #[default]
    ThisPc,
    Host,
}

/// What an app header's block button does: ask, or block without asking until Kiku quits or always.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BlockAnswer {
    #[default]
    Ask,
    Session,
    Always,
}

impl BlockAnswer {
    fn id(self) -> &'static str {
        match self {
            BlockAnswer::Ask => "ask",
            BlockAnswer::Session => "session",
            BlockAnswer::Always => "always",
        }
    }
}

/// How your lines stand out among an app's lines: italic, on a highlight, or both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum YourLines {
    Italic,
    #[default]
    Highlight,
    Both,
}

impl YourLines {
    pub const ALL: [YourLines; 3] = [YourLines::Italic, YourLines::Highlight, YourLines::Both];

    pub fn italic(self) -> bool {
        self != YourLines::Highlight
    }

    pub fn highlight(self) -> bool {
        self != YourLines::Italic
    }

    fn id(self) -> &'static str {
        match self {
            YourLines::Italic => "italic",
            YourLines::Highlight => "highlight",
            YourLines::Both => "both",
        }
    }
}

/// How a speaker's name is shown on the lines it said.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LabelStyle {
    /// "Name:" before every line.
    EveryLine,
    /// The name once per turn, then a rail in the speaker's colour down the turn's lines.
    Turns,
    /// A short tag on every line, tinted in the speaker's colour.
    Tags,
    /// The rail only; the name shows under the pointer.
    Colour,
    /// A round badge with the number or initial at each turn.
    Badges,
    /// A small header with the name above each turn.
    Blocks,
}

impl LabelStyle {
    pub const ALL: [LabelStyle; 6] = [LabelStyle::EveryLine, LabelStyle::Turns, LabelStyle::Tags, LabelStyle::Colour, LabelStyle::Badges, LabelStyle::Blocks];

    fn id(self) -> &'static str {
        match self {
            LabelStyle::EveryLine => "every-line",
            LabelStyle::Turns => "turns",
            LabelStyle::Tags => "tags",
            LabelStyle::Colour => "colour",
            LabelStyle::Badges => "badges",
            LabelStyle::Blocks => "blocks",
        }
    }

    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|style| style.id() == id)
    }

    /// The style for a pill of captions mode, where each line stands alone: the ones that read on a single
    /// line stay, the others become tags.
    pub fn on_a_pill(self) -> Self {
        match self {
            LabelStyle::EveryLine | LabelStyle::Badges => self,
            _ => LabelStyle::Tags,
        }
    }
}

/// The label style of your lines (your mic) and of the other speakers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Labels {
    pub you: LabelStyle,
    pub speakers: LabelStyle,
}

impl Default for Labels {
    fn default() -> Self {
        Self { you: LabelStyle::EveryLine, speakers: LabelStyle::Turns }
    }
}

impl Labels {
    /// The style for a line of yours (`mine`) or of another speaker.
    pub fn style(self, mine: bool) -> LabelStyle {
        if mine { self.you } else { self.speakers }
    }
}

impl Settings {
    pub fn choice(&self) -> Choice {
        Choice { model: catalog::by_id_or_default(&self.model), device: self.device }
    }
}

impl Default for Settings {
    /// Gates start fully open; the speech detector inside each model still ignores silence.
    fn default() -> Self {
        Self {
            mic_threshold_db: THRESHOLD_MIN_DB,
            computer_threshold_db: THRESHOLD_MIN_DB,
            model: catalog::DEFAULT_ID.into(),
            device: Device::Cpu,
            auto_save: true,
            save_mic_only: false,
            keep_days: DEFAULT_KEEP_DAYS,
            keybinds: Keybinds::default(),
            themes: Themes::default(),
            subtitles: SubtitleSettings::default(),
            auto_fold_minutes: 2,
            block_answer: BlockAnswer::Ask,
            your_lines: YourLines::default(),
            labels: Labels::default(),
            blocked: Vec::new(),
            pinned: Vec::new(),
            check_updates: true,
            opacity: Opacity::default(),
            locked_opacity: Opacity::default(),
            dictation_only: false,
            voices_apps: true,
            voices_mic: false,
            voices_across_apps: false,
            words: WordSettings::default(),
            engine_where: EngineWhere::ThisPc,
            engine_host: String::new(),
            host_on: false,
            macros_wake: String::new(),
            run_programs: CommandPolicy::default(),
            mode_phrases: BuiltinPhrases::default(),
            dictation: DictationSettings::default(),
        }
    }
}

impl Settings {
    /// The saved settings, or defaults for anything missing or unreadable.
    pub fn load() -> Self {
        fs::read_to_string(path()).map(|text| Self::parse(&text)).unwrap_or_default()
    }

    /// Saves the settings in one step, so a crash while saving leaves the previous ones.
    pub fn save(&self) -> std::io::Result<()> {
        let path = path();
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        transcripts::replace(&path, &self.to_text())
    }

    pub fn parse(text: &str) -> Self {
        let lines: Vec<(&str, &str)> = text.lines().filter_map(|line| line.split_once('=')).map(|(key, value)| (key.trim(), value.trim())).collect();
        let (mut settings, mut subtitles) = (Self::default(), Vec::new());
        let (mut locked_window, mut locked_text) = (None, None);
        for &(key, value) in &lines {
            match key {
                "mic_threshold_db" => settings.mic_threshold_db = threshold_db(value).unwrap_or(settings.mic_threshold_db),
                "computer_threshold_db" => {
                    settings.computer_threshold_db = threshold_db(value).unwrap_or(settings.computer_threshold_db)
                }
                "model" => settings.model = value.to_owned(),
                "device" => settings.device = if value == "gpu" { Device::Cuda } else { Device::Cpu },
                "keep_days" => settings.keep_days = value.parse().unwrap_or(settings.keep_days),
                "save_mode" => settings.auto_save = value != "manual",
                "auto_save" => settings.save_mic_only = value == "mine",
                "auto_fold" => settings.auto_fold_minutes = value.parse().unwrap_or(settings.auto_fold_minutes),
                "block_answer" => {
                    let answers = [BlockAnswer::Ask, BlockAnswer::Session, BlockAnswer::Always];
                    settings.block_answer = answers.into_iter().find(|answer| answer.id() == value).unwrap_or_default();
                }
                "your_lines" => settings.your_lines = YourLines::ALL.into_iter().find(|look| look.id() == value).unwrap_or_default(),
                "blocked" if !value.is_empty() => settings.blocked.push(value.to_owned()),
                "pinned" if !value.is_empty() => settings.pinned.push(value.to_owned()),
                "check_updates" => settings.check_updates = value != "off",
                "dictation_only" => settings.dictation_only = value == "on",
                "labels.you" => settings.labels.you = LabelStyle::from_id(value).unwrap_or(Labels::default().you),
                "labels.speakers" => settings.labels.speakers = LabelStyle::from_id(value).unwrap_or(Labels::default().speakers),
                "voices.apps" => settings.voices_apps = value != "off",
                "voices.mic" => settings.voices_mic = value == "on",
                "voices.recognise" => settings.voices_across_apps = value == "across-apps",
                "engine.where" => settings.engine_where = if value == "host" { EngineWhere::Host } else { EngineWhere::ThisPc },
                "engine.host" => settings.engine_host = value.to_owned(),
                "host.on" => settings.host_on = value == "true",
                "macros.wake" => settings.macros_wake = value.to_owned(),
                "macros.run" => settings.run_programs.enabled = value == "on",
                "macros.run_anywhere" => settings.run_programs.anywhere = value == "on",
                "macros.phrases" => settings.mode_phrases = BuiltinPhrases::from_turned_off(value),
                "window_opacity" => settings.opacity.window = percent(value, MIN_WINDOW_OPACITY).unwrap_or(settings.opacity.window),
                "text_opacity" => settings.opacity.text = percent(value, MIN_TEXT_OPACITY).unwrap_or(settings.opacity.text),
                "locked_window_opacity" => locked_window = percent(value, MIN_WINDOW_OPACITY),
                "locked_text_opacity" => locked_text = percent(value, MIN_TEXT_OPACITY),
                // Read together below, with the captions colours of older settings.
                key if key == "theme" || key.starts_with("custom.") => {}
                key if key.starts_with("subtitles.") => subtitles.push((key, value)),
                key if key.starts_with("words.") => settings.words.apply_setting(key, value),
                key if key.starts_with("dictation.") => settings.dictation.apply_setting(key, value),
                key => settings.keybinds.apply_setting(key, value),
            }
        }
        settings.locked_opacity = Opacity {
            window: locked_window.unwrap_or(settings.opacity.window),
            text: locked_text.unwrap_or(settings.opacity.text),
        };
        settings.subtitles.apply_settings(&subtitles);
        settings.themes = Themes::from_settings(&lines);
        settings
    }

    pub fn to_text(&self) -> String {
        let blocked: String = self.blocked.iter().map(|name| format!("blocked = {name}\n")).collect();
        let pinned: String = self.pinned.iter().map(|name| format!("pinned = {name}\n")).collect();
        format!(
            "mic_threshold_db = {}\ncomputer_threshold_db = {}\nmodel = {}\ndevice = {}\nsave_mode = {}\nauto_save = {}\nkeep_days = {}\nauto_fold = {}\nblock_answer = {}\nyour_lines = {}\ncheck_updates = {}\nwindow_opacity = {}\ntext_opacity = {}\nlocked_window_opacity = {}\nlocked_text_opacity = {}\ndictation_only = {}\nvoices.apps = {}\nvoices.mic = {}\nvoices.recognise = {}\nlabels.you = {}\nlabels.speakers = {}\nengine.where = {}\nengine.host = {}\nhost.on = {}\nmacros.wake = {}\nmacros.run = {}\nmacros.run_anywhere = {}\nmacros.phrases = {}\n{}{blocked}{pinned}{}{}{}{}",
            self.mic_threshold_db,
            self.computer_threshold_db,
            self.model,
            if self.device == Device::Cuda { "gpu" } else { "cpu" },
            if self.auto_save { "auto" } else { "manual" },
            if self.save_mic_only { "mine" } else { "everything" },
            self.keep_days,
            self.auto_fold_minutes,
            self.block_answer.id(),
            self.your_lines.id(),
            if self.check_updates { "on" } else { "off" },
            self.opacity.window,
            self.opacity.text,
            self.locked_opacity.window,
            self.locked_opacity.text,
            if self.dictation_only { "on" } else { "off" },
            if self.voices_apps { "on" } else { "off" },
            if self.voices_mic { "on" } else { "off" },
            if self.voices_across_apps { "across-apps" } else { "each-app" },
            self.labels.you.id(),
            self.labels.speakers.id(),
            if self.engine_where == EngineWhere::Host { "host" } else { "this-pc" },
            self.engine_host,
            self.host_on,
            self.macros_wake,
            if self.run_programs.enabled { "on" } else { "off" },
            if self.run_programs.anywhere { "on" } else { "off" },
            self.mode_phrases.turned_off(),
            self.themes.to_settings(),
            self.keybinds.to_settings(),
            self.subtitles.to_settings(),
            self.words.to_settings(),
            self.dictation.to_settings()
        )
    }
}

/// Whether settings were ever saved: if not, this is the app's first run.
pub fn exist() -> bool {
    path().exists()
}

/// A sensitivity read from the file, kept to the slider's range: a hand-edited NaN would keep the gate shut.
fn threshold_db(value: &str) -> Option<f32> {
    value.parse::<f32>().ok().filter(|db| db.is_finite()).map(|db| db.clamp(THRESHOLD_MIN_DB, THRESHOLD_MAX_DB))
}

fn path() -> PathBuf {
    paths::data_dir().join("settings.txt")
}

/// A percentage from `min` to 100, from its settings value.
fn percent(value: &str, min: u8) -> Option<u8> {
    value.parse::<u8>().ok().map(|percent| percent.clamp(min, 100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;

    #[test]
    fn settings_round_trip_and_tolerate_junk() {
        let mut keybinds = Keybinds::default();
        keybinds.set_hold(vec![crate::keybinds::Key::Ctrl, crate::keybinds::Key::Alt]).unwrap();
        let settings = Settings {
            mic_threshold_db: -42.5,
            computer_threshold_db: -60.0,
            model: "moonshine-small".into(),
            device: Device::Cuda,
            auto_save: false,
            save_mic_only: true,
            keep_days: 7,
            keybinds,
            themes: {
                let mut themes = Themes::from(Theme::Blossom);
                themes.edit(|colours| colours.background = 0x101010);
                themes
            },
            subtitles: SubtitleSettings { on: true, rows: 3, ..Default::default() },
            auto_fold_minutes: 10,
            block_answer: BlockAnswer::Always,
            your_lines: YourLines::Both,
            labels: Labels { you: LabelStyle::Blocks, speakers: LabelStyle::Badges },
            blocked: vec!["Discord".into(), "Steam, Inc. = client".into()],
            pinned: vec!["Slack".into()],
            check_updates: false,
            opacity: Opacity { window: 60, text: 90 },
            locked_opacity: Opacity { window: 20, text: 70 },
            dictation_only: true,
            voices_apps: false,
            voices_mic: true,
            voices_across_apps: true,
            words: WordSettings { rules: crate::words::Scope::Captions, transforms: crate::words::Scope::Both, hotwords: false, strength: 1.0, capitals: false },
            engine_where: EngineWhere::Host,
            engine_host: "kiku://studio:7300/#ab.cd".into(),
            host_on: true,
            macros_wake: String::new(),
            run_programs: CommandPolicy { enabled: true, anywhere: true },
            mode_phrases: BuiltinPhrases { dictation_off: false, what_can_i_say: false, ..BuiltinPhrases::default() },
            dictation: DictationSettings { key: crate::dictation::DictationKey::Toggle, release_delay: std::time::Duration::from_millis(750), stop: vec!["over and out".into(), "that's all Kiku".into()] },
        };
        assert_eq!(Settings::parse(&settings.to_text()), settings);
        assert_eq!(Settings::parse("mic_threshold_db = loud\nunknown = 1"), Settings::default());
        assert_eq!(Settings::parse("mic_threshold_db = NaN\ncomputer_threshold_db = 50").computer_threshold_db, THRESHOLD_MAX_DB);
        assert_eq!(Settings::parse("mic_threshold_db = NaN").mic_threshold_db, Settings::default().mic_threshold_db);
        let defaults = Settings::default();
        assert!(defaults.voices_apps && !defaults.voices_mic, "apps are told apart by default, the mic stays You");
        assert!(!defaults.voices_across_apps, "speakers are recognised in each app unless asked otherwise");
        assert_eq!(defaults.labels, Labels { you: LabelStyle::EveryLine, speakers: LabelStyle::Turns });
        assert_eq!(Settings::parse("labels.you = sideways").labels, defaults.labels, "an unknown style keeps the default");
        assert_eq!(Settings::parse("voices = on"), defaults, "0.5's unreleased line is ignored");
        let older = Settings::parse("window_opacity = 40\ntext_opacity = 80");
        assert_eq!(older.locked_opacity, older.opacity, "locked follows unlocked until set");
    }
}
