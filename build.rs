use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    stamp_build_info();

    // Tell Cargo to rerun this script if the themes directory changes
    println!("cargo:rerun-if-changed=assets/themes");

    let out_dir = env::var("OUT_DIR").unwrap();
    let out_dir = Path::new(&out_dir);

    // Build the theme set
    match build_theme_set() {
        Ok(theme_set) => {
            println!("Built theme set with {} themes", theme_set.themes.len());

            // Serialize each theme individually and generate the themes module
            generate_themes_module(&theme_set, out_dir);
        }
        Err(e) => {
            eprintln!("Warning: Failed to build theme set: {e}");
            eprintln!(
                "No theme could be loaded from assets/themes, including the bundled default."
            );
            eprintln!("The TUI will fail to load a theme.");
            let empty_theme_set = syntect::highlighting::ThemeSet::new();
            generate_themes_module(&empty_theme_set, out_dir);
        }
    }
}

/// The default theme ships in the tree rather than in an optional submodule, so a
/// checkout whose theme submodules are uninitialized still has the TUI's default
/// (`DEFAULT_THEME`) available. It is loaded before the submodule directories; a
/// submodule that provides the same theme is inserted under the same name later,
/// so a full checkout keeps the appearance it had.
const BUNDLED_DEFAULT_DIR: &str = "assets/themes/default";
const BUNDLED_DEFAULT_THEME: &str = "assets/themes/default/Catppuccin Frappe.tmTheme";

fn build_theme_set() -> Result<syntect::highlighting::ThemeSet, Box<dyn std::error::Error>> {
    use syntect::highlighting::ThemeSet;

    let mut theme_set = ThemeSet::new();
    let assets_dir = PathBuf::from("assets/themes");

    if !assets_dir.exists() {
        return Err("assets/themes directory not found".into());
    }

    // The bundled default theme is not in a submodule and must be present either way.
    add_theme_file(&mut theme_set, Path::new(BUNDLED_DEFAULT_THEME));

    // Load standalone .tmTheme files from the themes directory
    for entry in fs::read_dir(&assets_dir)? {
        let entry = entry?;
        let path = entry.path();

        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("tmTheme") {
            add_theme_file(&mut theme_set, &path);
        }
    }

    // Load themes from submodule directories
    for entry in fs::read_dir(&assets_dir)? {
        let entry = entry?;
        let path = entry.path();

        // Already loaded above. When a submodule provides the same theme, it is
        // inserted here under the same name and so is the one kept.
        if path.as_path() == Path::new(BUNDLED_DEFAULT_DIR) {
            continue;
        }

        if path.is_dir() {
            // Try to load all themes from this directory
            match theme_set.add_from_folder(&path) {
                Ok(()) => {
                    println!("Loaded themes from {:?}", path.file_name().unwrap());
                }
                Err(e) => {
                    eprintln!(
                        "Warning: Failed to load themes from {:?}: {}",
                        path.file_name().unwrap(),
                        e
                    );
                }
            }
        }
    }

    if theme_set.themes.is_empty() {
        return Err("No themes were loaded".into());
    }

    Ok(theme_set)
}

/// Load one `.tmTheme` file into `theme_set`, naming it by its file stem. A file
/// that fails to load is reported and skipped; the build continues with the rest.
fn add_theme_file(theme_set: &mut syntect::highlighting::ThemeSet, path: &Path) {
    match syntect::highlighting::ThemeSet::get_theme(path) {
        Ok(theme) => {
            let theme_name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_string();
            println!("Loaded theme: {theme_name}");
            theme_set.themes.insert(theme_name, theme);
        }
        Err(e) => {
            eprintln!("Warning: Failed to load theme {path:?}: {e}");
        }
    }
}

fn generate_themes_module(theme_set: &syntect::highlighting::ThemeSet, out_dir: &Path) {
    let themes_dir = out_dir.join("themes");
    fs::create_dir_all(&themes_dir).expect("Failed to create themes directory");

    let mut theme_names: Vec<_> = theme_set.themes.keys().cloned().collect();
    theme_names.sort();

    // Serialize each theme individually
    for (name, theme) in &theme_set.themes {
        let theme_bytes = syntect::dumps::dump_binary(theme);
        let safe_filename = name.replace(' ', "_").replace("(", "").replace(")", "");
        let theme_path = themes_dir.join(format!("{safe_filename}.bin"));
        fs::write(&theme_path, theme_bytes)
            .unwrap_or_else(|e| panic!("Failed to write theme {name}: {e}"));
    }

    // Generate the themes.rs module
    let mut content = String::from("// Auto-generated by build.rs\n\n");
    content.push_str("use syntect::highlighting::Theme;\n\n");

    // Generate the load_theme function
    content.push_str("pub fn load_theme(name: &str) -> Option<Theme> {\n");

    if theme_names.is_empty() {
        // No themes available - just return None
        content.push_str("    None\n");
    } else {
        // Generate match expression for available themes
        content.push_str("    match name {\n");

        for name in &theme_names {
            let safe_filename = name.replace(' ', "_").replace("(", "").replace(")", "");
            content.push_str(&format!(
                "        {name:?} => Some(syntect::dumps::from_binary(include_bytes!(concat!(env!(\"OUT_DIR\"), \"/themes/{safe_filename}.bin\")))),\n"
            ));
        }

        content.push_str("        _ => None,\n");
        content.push_str("    }\n");
    }

    content.push_str("}\n\n");

    // Generate THEME_NAMES constant
    content.push_str("pub const THEME_NAMES: &[&str] = &[\n");
    for name in &theme_names {
        content.push_str(&format!("    {name:?},\n"));
    }
    content.push_str("];\n");

    let module_path = out_dir.join("themes.rs");
    fs::write(&module_path, content).expect("Failed to write themes.rs");
}

/// Sets `EFFERENCE_BUILD_INFO`, the text after the version in `efference --version`: the
/// git revision the tree was at (`+dirty` when it had uncommitted changes) and the cargo
/// profile directory the build went to (`debug`, `release`, `dist`). Either is left out
/// when it cannot be read, as in a source archive with no `.git`.
fn stamp_build_info() {
    // A build script cannot import the crate it builds, so `platform::spawn` is out of
    // reach; the helper exists to bound a child's lifetime under the host, and this one
    // runs a short `git` at build time.
    #[allow(clippy::disallowed_methods)]
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    // The dirty flag follows the source, so the script reruns when it changes; HEAD and the
    // index cover commits and staging.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        println!("cargo:rerun-if-changed={git_dir}/HEAD");
        println!("cargo:rerun-if-changed={git_dir}/index");
    }

    let revision = git(&["rev-parse", "--short=9", "HEAD"]).filter(|r| !r.is_empty());
    let dirty =
        git(&["status", "--porcelain", "--untracked-files=no"]).is_some_and(|s| !s.is_empty());

    // OUT_DIR is `<target>/[<triple>/]<profile>/build/<package>/.../out`; the profile is
    // the directory above `build`. (`PROFILE` says only debug or release, not `dist`.)
    let profile = env::var("OUT_DIR")
        .ok()
        .and_then(|out| {
            Path::new(&out)
                .ancestors()
                .find(|p| p.file_name().is_some_and(|n| n == "build"))
                .and_then(|build| {
                    build
                        .parent()?
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                })
        })
        .or_else(|| env::var("PROFILE").ok());

    let mut parts = Vec::new();
    if let Some(revision) = revision {
        parts.push(if dirty {
            format!("{revision}+dirty")
        } else {
            revision
        });
    }
    parts.extend(profile);
    let info = if parts.is_empty() {
        String::new()
    } else {
        format!(" ({})", parts.join(", "))
    };
    println!("cargo:rustc-env=EFFERENCE_BUILD_INFO={info}");
}
