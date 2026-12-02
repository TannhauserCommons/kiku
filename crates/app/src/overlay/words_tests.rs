//! Word rules where the app uses them: what Fix a mistake hands the word book and what the caption and
//! dictation paths do with the file afterwards. The overlay's own handlers need a window; these run the
//! calls they make.

use std::{fs, path::PathBuf};

use kiku_core::{
    controls::Controls,
    macros::{MacroBook, Step, Template},
    settings::Settings,
    words::{Output, WordBook, WordSettings},
};

use super::{correction_for, view::Correction, without_speaker};

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("kiku-words-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).unwrap();
    folder
}

fn controls_with(name: &str, words: &str) -> (Controls, PathBuf) {
    let dir = folder(name);
    fs::write(dir.join("words.txt"), words).unwrap();
    fs::write(dir.join("macros.toml"), "").unwrap();
    let mut controls = Controls::new(-50.0, -50.0, Settings::default().choice());
    controls.words = WordBook::at(dir.join("words.txt"));
    controls.words.refresh();
    controls.macros = MacroBook::at(dir.clone());
    controls.macros.refresh(&controls.words.words());
    (controls, dir)
}

fn dictated(controls: &Controls, said: &[&str]) -> Vec<Step> {
    controls.macros.refresh(&controls.words.words());
    controls.macros.macros().plan(said, "Notepad", &controls.words.settings(), &controls.mode())
}

fn paste(text: &str) -> Step {
    Step::Paste { text: Template::literal(text), from: None }
}

// The selected text keeps its spaces; a named line loses only its label and the colon and space after it.
#[test]
fn x1_a_selection_loses_only_its_speaker_label() {
    assert_eq!(without_speaker("Alex: um, so ", Some("Alex")), "um, so ");
    assert_eq!(without_speaker("Alex:  two spaces", Some("Alex")), " two spaces");
    assert_eq!(without_speaker(" um so", Some("Alex")), " um so");
    assert_eq!(without_speaker("Alexander: hi", Some("Alex")), "Alexander: hi");
    assert_eq!(without_speaker(" um ", None), " um ");
    assert_eq!(correction_for(" um ", "You".into()).heard.text, " um ", "the card starts with the selected spaces");
}

// Fix a mistake: the two boxes' text goes to the book exactly as typed, the file keeps every other line as it
// was, and the rule reads back and acts the same.
#[test]
fn x2_fix_a_mistake_saves_and_reloads_the_spaces_that_matter() {
    let before = "# my words\nhello => hi   # greets\n~ \\d+ => #\n[Discord]\nbrb => be right back\n";
    let (controls, dir) = controls_with("fix", before);
    let mut correction = Correction::default();
    correction.heard.set(" um ");
    correction.fix.set(" $");
    controls.words.add_rule(&correction.heard.text, &correction.fix.text, None).unwrap();
    let mut correction = Correction::default();
    correction.heard.set("hashtag ");
    correction.fix.set("#");
    controls.words.add_rule(&correction.heard.text, &correction.fix.text, Some("Discord")).unwrap();
    let saved = fs::read_to_string(dir.join("words.txt")).unwrap();
    let kept: Vec<&str> = saved.lines().filter(|line| !line.is_empty() && !line.contains("um") && !line.contains("hashtag")).collect();
    assert_eq!(kept.join("\n") + "\n", before, "every other line is as it was");
    assert!(saved.contains("\" um \" => \" $\"") && saved.contains("\"hashtag \" => #"), "{saved}");

    let reread = WordBook::at(dir.join("words.txt"));
    assert!(reread.refresh() && reread.words().skipped.is_empty());
    assert_eq!(reread.apply("I um think hello", "Notepad", Output::Captions), "I $think hi");
}

// Captions and dictation read one file: an inline snippet is pasted once, and a rule's capital follows the setting in both.
#[test]
fn x3_captions_and_dictation_follow_the_file_and_the_capitals_setting() {
    let file = "> sig => paste Regards\num =>\n\"colour\" => color\n~ (?<a>\\S+) now => $a $a\n";
    let (controls, _dir) = controls_with("paths", file);
    let heard = "Um, colour sig now";
    let on = WordSettings { capitals: true, ..controls.words.settings() };
    let off = WordSettings { capitals: false, ..on };

    controls.words.set_settings(on);
    assert_eq!(dictated(&controls, &[heard]), vec![paste("Color Regards now ")], "capitals on, one paste");
    assert_eq!(controls.words.apply(heard, "You", Output::Captions), "Color sig sig", "captions show the phrase as text");

    controls.words.set_settings(off);
    assert_eq!(dictated(&controls, &[heard]), vec![paste("color Regards now ")], "capitals off");
    assert_eq!(controls.words.apply(heard, "You", Output::Captions), "color sig sig");
}
