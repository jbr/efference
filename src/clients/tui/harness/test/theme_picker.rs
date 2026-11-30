//! The theme picker saves `[tui] theme` to the user configuration on Enter and writes nothing on
//! Esc (docs/tui.md, "Display settings"). Each test runs against a scratch home directory.

use super::*;
use crate::config::user_config::TuiConfig;
use std::path::{Path, PathBuf};

const CONFIG: &str = "#:schema https://example.test/user.v1.json\n\
    # my notes\n\
    [defaults]\n\
    # keep this\n\
    spotter = \"work/some-model\"\n\n\
    [tui]\n\
    images = \"off\" # no pictures\n\n\
    [connections.work]\n\
    provider = \"anthropic\"\n\
    auth = { kind = \"env\", key = \"K\" }\n";

fn scratch_home(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("eff-theme-picker-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".efference")).unwrap();
    home
}

fn config_path(home: &Path) -> PathBuf {
    home.join(".efference/config.toml")
}

/// A screenplay whose picker saves into `home`, opened and moved one theme down from the default.
fn picker_in(home: &Path) -> Screenplay<'static> {
    let mut play = Screenplay::new(100, 24);
    play.state.user_home = Some(home.to_path_buf());
    play.state.open_theme_picker();
    play.route_key(KeyCode::Down, KeyModifiers::NONE);
    play
}

fn chosen(play: &Screenplay<'_>) -> String {
    play.state
        .current_theme_name
        .clone()
        .expect("a theme is active")
}

#[test]
fn enter_saves_the_chosen_theme_and_a_fresh_launch_reads_it() {
    let home = scratch_home("save");
    std::fs::write(config_path(&home), CONFIG).unwrap();
    let mut play = picker_in(&home);
    let theme = chosen(&play);
    assert_ne!(theme, crate::clients::tui::DEFAULT_THEME);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);

    assert_eq!(
        play.state.ui.debug_message.to_string(),
        format!("Theme saved: {theme}")
    );
    assert!(play.find("Theme saved").is_some());
    assert_eq!(TuiConfig::load(&home).unwrap().theme, Some(theme.clone()));
    let text = std::fs::read_to_string(config_path(&home)).unwrap();
    assert_eq!(
        text,
        CONFIG.replace(
            "images = \"off\" # no pictures\n",
            &format!("images = \"off\" # no pictures\ntheme = \"{theme}\"\n")
        )
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn escape_restores_the_theme_and_writes_nothing() {
    let home = scratch_home("escape");
    std::fs::write(config_path(&home), CONFIG).unwrap();
    let mut play = picker_in(&home);
    assert_ne!(chosen(&play), crate::clients::tui::DEFAULT_THEME);
    play.route_key(KeyCode::Esc, KeyModifiers::NONE);

    assert_eq!(chosen(&play), crate::clients::tui::DEFAULT_THEME);
    assert_eq!(std::fs::read_to_string(config_path(&home)).unwrap(), CONFIG);
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn an_invalid_config_is_left_alone_and_the_theme_stays_active_unsaved() {
    let home = scratch_home("invalid");
    let broken = "[tui\ntheme = \n";
    std::fs::write(config_path(&home), broken).unwrap();
    let mut play = picker_in(&home);
    let theme = chosen(&play);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);

    let message = play.state.ui.debug_message.to_string();
    assert!(message.contains("not saved"), "{message}");
    assert!(!message.contains("Theme saved"), "{message}");
    assert_eq!(chosen(&play), theme);
    assert_eq!(std::fs::read_to_string(config_path(&home)).unwrap(), broken);
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn an_unwritable_config_is_not_reported_saved() {
    let home = scratch_home("unwritable");
    // A directory where the file belongs: reading it fails, so the write never starts.
    std::fs::create_dir(config_path(&home)).unwrap();
    let mut play = picker_in(&home);
    let theme = chosen(&play);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);

    let message = play.state.ui.debug_message.to_string();
    assert!(message.contains("not saved"), "{message}");
    assert_eq!(chosen(&play), theme);
    assert!(config_path(&home).is_dir());
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn without_a_home_directory_the_choice_is_not_saved() {
    let mut play = Screenplay::new(100, 24);
    play.state.open_theme_picker();
    play.route_key(KeyCode::Down, KeyModifiers::NONE);
    play.route_key(KeyCode::Enter, KeyModifiers::NONE);
    let message = play.state.ui.debug_message.to_string();
    assert!(message.contains("not saved"), "{message}");
}
