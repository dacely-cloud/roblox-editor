//! Check Rust's hard-coded UI text against the egui families available on a
//! clean machine. Tokenize Rust so comments, raw strings and escapes work.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use epaint::FontFamily;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use skrifa::MetadataProvider;

fn collect(tokens: TokenStream, path: &Path, glyphs: &mut BTreeMap<char, BTreeSet<String>>) {
    let mut after_hash = false;
    let mut test_body = false;
    for token in tokens {
        let attribute = after_hash;
        after_hash = matches!(&token, TokenTree::Punct(p) if p.as_char() == '#');
        match token {
            TokenTree::Group(group) => {
                // Input methods, file parsers and log tests exercise Unicode that
                // isn't part of the editor UI. Keep checking the rest of the file.
                if attribute && group.delimiter() == Delimiter::Bracket {
                    let mut attr = group.stream().into_iter();
                    if matches!(attr.next(), Some(TokenTree::Ident(id)) if id == "test")
                        && attr.next().is_none()
                    {
                        test_body = true;
                        continue;
                    }
                }
                if group.delimiter() == Delimiter::Brace && std::mem::take(&mut test_body) {
                    continue;
                }
                // Doc comments are desugared to #[doc = "..."].
                if group.delimiter() == Delimiter::Bracket
                    && matches!(group.stream().into_iter().next(), Some(TokenTree::Ident(id)) if id == "doc")
                {
                    continue;
                }
                collect(group.stream(), path, glyphs);
            }
            TokenTree::Literal(literal) => {
                let line = literal.span().start().line;
                let Ok(value) = syn::parse2::<syn::Lit>(TokenTree::Literal(literal).into()) else {
                    continue;
                };
                let value = match value {
                    syn::Lit::Str(text) => text.value(),
                    syn::Lit::Char(ch) => ch.value().to_string(),
                    _ => continue,
                };
                for ch in value.chars().filter(|c| !c.is_ascii()) {
                    let file = path.file_name().unwrap().to_str().unwrap();
                    // Clip serialization round-trips arbitrary event names through Luau.
                    if ch == '🦀' && path.ends_with("bee_animate/tests.rs") {
                        continue;
                    }
                    // Vim tests use multibyte script and clipboard text, not UI labels.
                    if matches!(ch, '日' | '外') && path.ends_with("addons/host.rs") {
                        continue;
                    }
                    if matches!(
                        (file, ch),
                        // Unicode transport/segmentation test data.
                        ("scripts.rs" | "writer.rs", '🦊')
                            | ("jupiter.rs", '🦊' | '世' | '界')
                            | ("globals_parity.rs", '\u{200d}')
                        // The Studio font fixtures exercise runtime-provided fonts.
                            | ("gui.rs", 'ו' | 'ל' | 'ם' | 'ע' | 'ש' | '\u{200d}' | '\u{fe0f}' | '🛒')
                            | ("ti.rs", '\u{0E00}'..='\u{0E7F}')
                        // The Output stack marker and zero-width space are stripped before display.
                            | ("runtime.rs" | "ui_shots.rs", '\u{2063}')
                            | ("script_editor.rs", '\u{200b}')
                        // DateTime ja-jp locale data (runtime script output, not editor UI text).
                            | ("ltypes.rs", '\u{4E00}'..='\u{9FFF}')
                        // Roblox's breakable-space class in GUI text truncation (a character test, never drawn).
                            | ("gui_walk.rs", '\u{3000}')
                    ) || (path.ends_with(Path::new("mcp").join("mod.rs"))
                        && matches!(ch, '\u{0E00}'..='\u{0E7F}'))
                    {
                        continue;
                    }
                    glyphs
                        .entry(ch)
                        .or_default()
                        .insert(format!("{}:{line}", path.display()));
                }
            }
            _ => {}
        }
    }
}

#[test]
fn only_test_bodies_are_excluded_from_ui_text() {
    let source = r#"
        mod panel {
            fn before() { label("α"); }
            #[test]
            #[ignore]
            fn handles_unicode() { input("你日本語🪐"); }
            fn after() { label("β"); }
            fn array() { let names = [test]; label("γ"); }
        }
    "#;
    let mut glyphs = BTreeMap::new();
    collect(source.parse().unwrap(), Path::new("panel.rs"), &mut glyphs);
    assert_eq!(glyphs.keys().copied().collect::<String>(), "αβγ");
}

fn rust_files(dir: &Path, paths: &mut Vec<PathBuf>) {
    for entry in dir.read_dir().unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, paths);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            paths.push(path);
        }
    }
}

#[test]
fn ui_literals_use_bundled_glyphs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).unwrap();
    let mut paths = Vec::new();
    rust_files(&root.join("src"), &mut paths);
    if let Ok(crates) = root.join("crates").read_dir() {
        for krate in crates {
            let src = krate.unwrap().path().join("src");
            if src.is_dir() {
                rust_files(&src, &mut paths);
            }
        }
    }

    let mut glyphs = BTreeMap::new();
    for path in paths {
        let source = std::fs::read_to_string(&path).unwrap();
        let tokens = source
            .parse()
            .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
        collect(tokens, path.strip_prefix(root).unwrap(), &mut glyphs);
    }

    let defs = roblox_editor_fonts::bundled_fonts();
    let covered = |family: &FontFamily, ch| {
        defs.families[family].iter().any(|name| {
            let font = &defs.font_data[name];
            skrifa::FontRef::from_index(&font.font, font.index)
                .unwrap()
                .charmap()
                .map(ch)
                .is_some()
        })
    };
    for name in ["check", "chevron-down", "pencil", "x"] {
        let (ch, family) = roblox_editor_fonts::glyph(name).unwrap();
        assert!(covered(&family, ch), "Missing bundled icon {name}");
    }
    let missing: Vec<_> = glyphs
        .iter()
        .filter_map(|(&ch, paths)| {
            (!covered(&FontFamily::Proportional, ch) || !covered(&FontFamily::Monospace, ch))
                .then(|| format!("{ch} (U+{:04X}) {paths:?}", ch as u32))
        })
        .collect();
    println!(
        "Checked {} glyphs: {}",
        glyphs.len(),
        glyphs.keys().collect::<String>()
    );
    assert!(
        missing.is_empty(),
        "Missing bundled UI glyphs:\n{}",
        missing.join("\n")
    );
}
