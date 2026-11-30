use super::*;
use std::path::PathBuf;

fn home(tag: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!("eff-tui-config-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".efference")).unwrap();
    home
}

#[test]
fn the_table_parses_beside_the_connections_and_expands_home() {
    let home = home("parse");
    std::fs::write(
        home.join(".efference/config.toml"),
        r#"
[tui]
theme = "~/themes/mine.tmTheme"
images = "iterm2"
frame-cost = true

[connections.work]
provider = "anthropic"
auth = { kind = "env", key = "K" }
"#,
    )
    .unwrap();
    let tui = TuiConfig::load(&home).unwrap();
    assert_eq!(
        tui,
        TuiConfig {
            theme: Some(home.join("themes/mine.tmTheme").display().to_string()),
            images: ImageMode::Iterm2,
            frame_cost: true,
        }
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn a_missing_table_is_the_defaults_and_an_unknown_key_or_mode_is_refused() {
    let home = home("edges");
    assert_eq!(
        TuiConfig::load(&home.join("nowhere")).unwrap(),
        TuiConfig::default()
    );
    std::fs::write(
        home.join(".efference/config.toml"),
        "[tui]\ntheme = \"Nord\"\n",
    )
    .unwrap();
    let tui = TuiConfig::load(&home).unwrap();
    assert_eq!(
        (tui.theme.as_deref(), tui.images, tui.frame_cost),
        (Some("Nord"), ImageMode::Auto, false)
    );
    for refused in ["[tui]\nimages = \"sixel\"\n", "[tui]\ncolour = \"x\"\n"] {
        std::fs::write(home.join(".efference/config.toml"), refused).unwrap();
        assert!(TuiConfig::load(&home).is_err(), "{refused}");
    }
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn save_theme_sets_only_the_theme_and_keeps_the_rest_of_the_file() {
    let home = home("save");
    let path = home.join(".efference/config.toml");
    let original = "#:schema https://example.test/user.v1.json\n\
        # notes\n\
        [tui]\n\
        theme = \"Nord\" # my favourite\n\
        images = \"off\"\n\n\
        [connections.work]\n\
        provider = \"anthropic\"\n\
        auth = { kind = \"env\", key = \"K\" }\n";
    std::fs::write(&path, original).unwrap();
    TuiConfig::save_theme(&home, "gruvbox-dark").unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        original.replace("\"Nord\"", "\"gruvbox-dark\"")
    );
    assert_eq!(
        TuiConfig::load(&home).unwrap().theme.as_deref(),
        Some("gruvbox-dark")
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn save_theme_adds_the_table_to_a_file_without_one() {
    let home = home("add-table");
    let path = home.join(".efference/config.toml");
    std::fs::write(&path, "# just notes\n[updates]\ncheck = false\n").unwrap();
    TuiConfig::save_theme(&home, "Nord").unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "# just notes\n[updates]\ncheck = false\n\n[tui]\ntheme = \"Nord\"\n"
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn save_theme_creates_a_missing_file_with_the_schema_line_and_owner_only_mode() {
    use std::os::unix::fs::PermissionsExt;
    let home = std::env::temp_dir().join(format!("eff-tui-config-create-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    TuiConfig::save_theme(&home, "Nord").unwrap();
    let path = home.join(".efference/config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("#:schema "), "{text}");
    assert!(text.ends_with("[tui]\ntheme = \"Nord\"\n"), "{text}");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        TuiConfig::load(&home).unwrap().theme.as_deref(),
        Some("Nord")
    );
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn save_theme_refuses_a_file_that_does_not_parse_and_leaves_it_alone() {
    let home = home("invalid");
    let path = home.join(".efference/config.toml");
    for broken in ["[tui\n", "[tui]\nbogus = 1\n", "[tui]\ntheme = [1]\n"] {
        std::fs::write(&path, broken).unwrap();
        let error = TuiConfig::save_theme(&home, "Nord")
            .unwrap_err()
            .to_string();
        assert!(error.contains("config.toml"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }
    std::fs::remove_dir_all(&home).unwrap();
}

#[test]
fn save_theme_follows_a_symlinked_config_and_leaves_no_temp_file() {
    let home = home("symlink");
    let dotfiles = home.join("dotfiles");
    std::fs::create_dir_all(&dotfiles).unwrap();
    let target = dotfiles.join("config.toml");
    std::fs::write(&target, "# mine\n").unwrap();
    let link = home.join(".efference/config.toml");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    TuiConfig::save_theme(&home, "Nord").unwrap();
    assert!(link.is_symlink());
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        "# mine\n[tui]\ntheme = \"Nord\"\n"
    );
    let leftovers: Vec<_> = std::fs::read_dir(&dotfiles).unwrap().collect();
    assert_eq!(leftovers.len(), 1);
    std::fs::remove_dir_all(&home).unwrap();
}
