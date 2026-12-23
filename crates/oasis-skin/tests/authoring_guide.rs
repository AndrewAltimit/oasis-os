//! The TOML in `docs/skin-authoring.md` must load: every key it shows has to
//! exist, and its worked example has to be a clean skin.

use oasis_skin::SkinSources;
use oasis_skin::{Skin, builtin::builtin_names};

const GUIDE: &str = include_str!("../../../docs/skin-authoring.md");

/// The ```` ```toml ```` blocks, each with the line before it.
fn toml_blocks() -> Vec<(String, String)> {
    let mut blocks = Vec::new();
    let mut intro = String::new();
    let mut open: Option<String> = None;
    for line in GUIDE.lines() {
        match &mut open {
            Some(text) if line == "```" => {
                blocks.push((intro.clone(), std::mem::take(text)));
                open = None;
            },
            Some(text) => {
                text.push_str(line);
                text.push('\n');
            },
            None if line == "```toml" => open = Some(String::new()),
            None if !line.trim().is_empty() => intro = line.to_string(),
            None => {},
        }
    }
    blocks
}

/// Load `text` as one of the skin files (the others empty).
fn load_as(file: &str, text: &str) -> Result<Skin, String> {
    let mut src = SkinSources {
        manifest: "name = \"guide\"",
        ..SkinSources::default()
    };
    match file {
        "skin.toml" => src.manifest = text,
        "layout.toml" => src.layout = text,
        "features.toml" => src.features = text,
        "theme.toml" => src.theme = text,
        "strings.toml" => src.strings = text,
        "corrupted.toml" => src.corrupted = Some(text),
        _ => return Err(format!("unknown file {file}")),
    }
    let skin = Skin::from_sources(&src).map_err(|e| e.to_string())?;
    if skin.schema_warnings.is_empty() {
        Ok(skin)
    } else {
        Err(skin.schema_warnings.join("; "))
    }
}

const FILES: [&str; 6] = [
    "skin.toml",
    "layout.toml",
    "features.toml",
    "theme.toml",
    "strings.toml",
    "corrupted.toml",
];

#[test]
fn every_toml_block_is_a_valid_skin_file() {
    let blocks = toml_blocks();
    assert!(blocks.len() > 30, "found {} blocks", blocks.len());
    let mut problems = Vec::new();
    for (intro, block) in &blocks {
        // A block may show parts of several files, each under `# <file>`.
        let mut parts = vec![String::new()];
        for line in block.lines() {
            if FILES.iter().any(|f| line.starts_with(&format!("# {f}"))) {
                parts.push(String::new());
            }
            if let Some(part) = parts.last_mut() {
                part.push_str(line);
                part.push('\n');
            }
        }
        for part in parts.iter().filter(|p| !p.trim().is_empty()) {
            let named = FILES
                .iter()
                .find(|f| part.starts_with(&format!("# {f}")) || intro.contains(**f));
            let tries: Vec<&str> = named.map_or(FILES.to_vec(), |f| vec![*f]);
            let results: Vec<_> = tries.iter().map(|f| load_as(f, part)).collect();
            if results.iter().all(Result::is_err) {
                let errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
                problems.push(format!("{intro}\n{part}  -> {}", errors.join("\n  -> ")));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n\n"));
}

#[test]
fn the_neon_example_lints_clean() {
    let blocks = toml_blocks();
    let file = |name: &str| {
        let intro = format!("Create `skins/neon/{name}`:");
        blocks
            .iter()
            .find(|(i, _)| *i == intro)
            .map(|(_, text)| text.as_str())
            .unwrap_or_else(|| panic!("no `{intro}` in the guide"))
    };
    let skin = Skin::from_sources(&SkinSources {
        manifest: file("skin.toml"),
        layout: file("layout.toml"),
        features: file("features.toml"),
        theme: file("theme.toml"),
        ..SkinSources::default()
    })
    .expect("neon loads");
    let warnings: Vec<_> = skin.validate().iter().map(ToString::to_string).collect();
    assert!(warnings.is_empty(), "{warnings:#?}");
}

#[test]
fn the_guide_lists_every_builtin_skin() {
    for name in builtin_names() {
        assert!(
            GUIDE.contains(&format!("| {name} |")),
            "{name} is not in the built-in skins table"
        );
    }
}
