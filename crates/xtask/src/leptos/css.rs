//! Bundles a route group's stylesheet (`crates/web/{app,hub}.css`) into one
//! minified asset:
//!
//! - `@import` chains are inlined depth first, and a file imported again is
//!   skipped, so its first import sets its place in the cascade.
//! - Type sizes (`font`, `font-size`, `line-height` and `--text-*`) turn from
//!   `px` into `rem`, so they follow the browser's text size setting. Layout
//!   lengths, SVG coordinates and panel widths stay in pixels.
//! - Every relative `url()` becomes a content-hashed file in `assets/`.

use super::{hash_asset, Result};
use lightningcss::{
    properties::{custom::CustomPropertyName, Property, PropertyId},
    rules::{CssRule, CssRuleList},
    stylesheet::{MinifyOptions, ParserOptions, PrinterOptions, StyleSheet},
    targets::{Browsers, Features, Targets},
    traits::IntoOwned,
    values::{ident::Ident, length::LengthValue, url::Url},
    visit_types,
    visitor::{Visit, VisitTypes, Visitor},
};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// The browsers the web client supports: Chrome and Edge 107, Firefox 104
/// and Safari 16, which get the vendor prefixes they need. Selectors and
/// colors print as written: wrapping a selector list in `:is()`, or adding
/// fallbacks for `oklch()` and `light-dark()`, would change how browsers that
/// support them match and paint.
fn targets() -> Targets {
    let version = |major: u32| Some(major << 16);
    Targets {
        browsers: Some(Browsers {
            chrome: version(107),
            edge: version(107),
            firefox: version(104),
            safari: version(16),
            ..Browsers::default()
        }),
        include: Features::empty(),
        exclude: Features::Selectors | Features::Colors,
    }
}

/// Bundles `entry` and returns the minified CSS. Files its `url()`s name are
/// copied into `assets` under hashed names.
pub(super) fn bundle(entry: &Path, assets: &Path) -> Result<String> {
    let files = Imports::default().order(entry)?;
    let sources = files
        .iter()
        .map(|(path, _)| path.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    let mut rules = Vec::new();
    let mut urls = BTreeMap::new();
    for (index, (path, code)) in files.iter().enumerate() {
        let mut sheet = parse(path, code, index)?;
        let mut rewrite = Rewrite {
            directory: path.parent().ok_or("Stylesheet has no directory.")?,
            assets,
            urls: &mut urls,
            type_size: false,
        };
        sheet.visit(&mut rewrite)?;
        rules.extend(
            sheet
                .rules
                .0
                .into_iter()
                .filter(|rule| !matches!(rule, CssRule::Import(_))),
        );
    }
    let mut sheet = StyleSheet::new(sources, CssRuleList(rules), ParserOptions::default());
    sheet
        .minify(MinifyOptions {
            targets: targets(),
            ..MinifyOptions::default()
        })
        .map_err(|error| format!("Minify {}: {error}", entry.display()))?;
    Ok(sheet
        .to_css(PrinterOptions {
            minify: true,
            targets: targets(),
            ..PrinterOptions::default()
        })
        .map_err(|error| format!("Print {}: {error}", entry.display()))?
        .code)
}

fn parse<'i>(path: &Path, code: &'i str, index: usize) -> Result<StyleSheet<'i>> {
    StyleSheet::parse(
        code,
        ParserOptions {
            filename: path.to_string_lossy().into_owned(),
            source_index: u32::try_from(index)?,
            ..ParserOptions::default()
        },
    )
    .map_err(|error| format!("Parse {}: {error}", path.display()).into())
}

/// Resolves `@import`s in the order the web client's cascade was built with:
/// each file once, at its first import, with a file's imports ahead of its own
/// rules, and an import-free file whose content repeats an earlier one
/// skipped. A browser would apply a repeated import at its last place instead;
/// `conversation.css` imports `source-control.css` twice, so the orders differ.
#[derive(Default)]
struct Imports {
    seen: HashSet<PathBuf>,
    contents: HashSet<String>,
    files: Vec<(PathBuf, String)>,
}

impl Imports {
    fn order(mut self, entry: &Path) -> Result<Vec<(PathBuf, String)>> {
        let entry = fs::canonicalize(entry)?;
        let code = fs::read_to_string(&entry)?;
        self.include(entry, code, &mut Vec::new())?;
        Ok(self.files)
    }

    fn include(&mut self, path: PathBuf, code: String, chain: &mut Vec<PathBuf>) -> Result<()> {
        let urls = imports(&path, &code)?;
        chain.push(path.clone());
        let directory = path.parent().ok_or("Stylesheet has no directory.")?;
        for import in &urls {
            let file = fs::canonicalize(directory.join(import))
                .map_err(|error| format!("Import {import} from {}: {error}", path.display()))?;
            if !self.seen.insert(file.clone()) || chain.contains(&file) {
                continue;
            }
            let code = fs::read_to_string(&file)?;
            if code.trim().is_empty() || self.contents.contains(&code) {
                continue;
            }
            if imports(&file, &code)?.is_empty() {
                self.contents.insert(code.clone());
            }
            self.include(file, code, chain)?;
        }
        chain.pop();
        self.files.push((path, code));
        Ok(())
    }
}

/// The relative `@import` URLs in `code`, in order. Conditional imports are
/// rejected: the bundle has no place to keep their conditions.
fn imports(path: &Path, code: &str) -> Result<Vec<String>> {
    let sheet = parse(path, code, 0)?;
    let mut urls = Vec::new();
    for rule in &sheet.rules.0 {
        if let CssRule::Import(import) = rule {
            if import.layer.is_some()
                || import.supports.is_some()
                || !import.media.media_queries.is_empty()
            {
                return Err(format!("Conditional @import in {}.", path.display()).into());
            }
            urls.push(import.url.to_string());
        }
    }
    Ok(urls)
}

struct Rewrite<'a> {
    directory: &'a Path,
    assets: &'a Path,
    /// Source file to hashed URL, so a file shared by several rules is copied once.
    urls: &'a mut BTreeMap<PathBuf, String>,
    /// Set while visiting a type size property.
    type_size: bool,
}

/// Whether `name` sets a type size. Every other length stays in pixels.
fn type_size(name: &str) -> bool {
    matches!(name, "font" | "font-size" | "line-height") || name.starts_with("--text-")
}

/// `property` as an unknown property with the same name and value, which
/// the minifier copies as written. Its transform handler folds `translate`,
/// `rotate` and `scale` into a `transform` in the same block, so
/// `transform: none; translate: none` became `transform: translate(0, 0)` and
/// phone sheets kept the `translate` that centers a desktop dialog.
fn opaque<'i>(property: &Property<'i>) -> Result<Property<'i>> {
    let name = property.property_id().name().to_owned();
    let value = property
        .value_to_css_string(PrinterOptions::default())
        .map_err(|error| format!("Print {name}: {error}"))?;
    let id = PropertyId::Custom(CustomPropertyName::Unknown(Ident(name.clone().into())));
    let parsed = Property::parse_string(id, &value, ParserOptions::default())
        .map_err(|error| format!("Reparse {name}: {error}"))?;
    Ok(parsed.into_owned())
}

fn local(url: &str) -> bool {
    !(url.is_empty()
        || url.starts_with('#')
        || url.starts_with('/')
        || url.starts_with("data:")
        || url.contains("://"))
}

impl<'i> Visitor<'i> for Rewrite<'_> {
    type Error = Box<dyn std::error::Error>;

    fn visit_types(&self) -> VisitTypes {
        visit_types!(PROPERTIES | LENGTHS | URLS)
    }

    fn visit_property(&mut self, property: &mut Property<'i>) -> Result<()> {
        if matches!(
            property,
            Property::Translate(_) | Property::Rotate(_) | Property::Scale(_)
        ) {
            *property = opaque(property)?;
            return Ok(());
        }
        self.type_size = type_size(property.property_id().name());
        let result = property.visit_children(self);
        self.type_size = false;
        result
    }

    fn visit_length(&mut self, length: &mut LengthValue) -> Result<()> {
        if let (true, LengthValue::Px(pixels)) = (self.type_size, &length) {
            *length = LengthValue::Rem(pixels / 16.0);
        }
        Ok(())
    }

    fn visit_url(&mut self, url: &mut Url<'i>) -> Result<()> {
        if !local(&url.url) {
            return Ok(());
        }
        // A query or fragment stays on the hashed URL.
        let (file, suffix) = url
            .url
            .split_at(url.url.find(['?', '#']).unwrap_or(url.url.len()));
        let source = fs::canonicalize(self.directory.join(file))
            .map_err(|error| format!("Missing CSS asset {}: {error}", url.url))?;
        let hashed = match self.urls.get(&source) {
            Some(hashed) => hashed.clone(),
            None => {
                let stem = source
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .ok_or("Invalid CSS asset name.")?;
                let extension = source
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .ok_or("CSS asset has no extension.")?;
                let hashed = hash_asset(&source, self.assets, stem, extension)?;
                self.urls.insert(source, hashed.clone());
                hashed
            }
        };
        url.url = format!("{hashed}{suffix}").into();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(directory: &Path, files: &[(&str, &str)]) -> Result<()> {
        for (name, code) in files {
            let path = directory.join(name);
            fs::create_dir_all(path.parent().ok_or("no parent")?)?;
            fs::write(path, code)?;
        }
        Ok(())
    }

    fn bundled(files: &[(&str, &str)]) -> Result<(String, tempfile::TempDir)> {
        let directory = tempfile::tempdir()?;
        write(directory.path(), files)?;
        let assets = directory.path().join("assets");
        fs::create_dir(&assets)?;
        let css = bundle(&directory.path().join("entry.css"), &assets)?;
        Ok((css, directory))
    }

    fn expect(css: &str, expected: &str) -> Result<()> {
        if css != expected {
            return Err(format!("bundled\n{css}\nexpected\n{expected}").into());
        }
        Ok(())
    }

    #[test]
    fn a_file_imported_again_keeps_its_first_place() -> Result<()> {
        let (css, _directory) = bundled(&[
            (
                "entry.css",
                r#"@import "./a.css"; @import "./b.css"; @import "./a.css"; @import "./d.css"; .entry { order: 4 }"#,
            ),
            ("a.css", ".a { order: 1 }"),
            (
                "b.css",
                r#"@import "./c.css"; @import "./a.css"; .b { order: 2 }"#,
            ),
            ("c.css", ".c { order: 3 }"),
            // The same content as c.css under another name.
            ("d.css", ".c { order: 3 }"),
        ])?;
        expect(&css, ".a{order:1}.c{order:3}.b{order:2}.entry{order:4}")
    }

    #[test]
    fn type_sizes_turn_into_rem_and_other_lengths_stay_in_pixels() -> Result<()> {
        // Cases from the PostCSS step this replaces: N px in a type size became N/16 rem.
        let (css, _directory) = bundled(&[(
            "entry.css",
            ".t { font-size: 13px; width: 16px; margin: 8px; }
             .l { line-height: 20px; }
             .f { font: 600 12px/18px sans-serif; }
             .v { font-size: max(var(--text-message), 16px); }
             :root { --text-sm: 13.5px; --gap: 12px; }
             @media (max-width: 767px) { .t { font-size: 15px; } }",
        )])?;
        expect(
            &css,
            ".t{width:16px;margin:8px;font-size:.8125rem}.l{line-height:1.25rem}\
             .f{font:600 .75rem/1.125rem sans-serif}.v{font-size:max(var(--text-message), 1rem)}\
             :root{--text-sm:.84375rem;--gap:12px}@media (max-width:767px){.t{font-size:.9375rem}}",
        )
    }

    #[test]
    fn relative_urls_become_hashed_assets() -> Result<()> {
        let (css, directory) = bundled(&[
            (
                "entry.css",
                r#"@import "./fonts/index.css"; .i { background: url("data:image/svg+xml,%3Csvg%3E") }"#,
            ),
            (
                "fonts/index.css",
                "@font-face { font-family: Inter; src: url(./files/inter.woff2) format('woff2'); }",
            ),
            ("fonts/files/inter.woff2", "font bytes"),
        ])?;
        let hash = crate::sha256(&directory.path().join("fonts/files/inter.woff2"))?;
        let name = format!("inter.{}.woff2", &hash[..16]);
        if !directory.path().join("assets").join(&name).is_file() {
            return Err(format!("{name} was not copied").into());
        }
        expect(
            &css,
            &format!(
                "@font-face{{font-family:Inter;src:url(/_leptos/assets/{name})format(\"woff2\")}}\
                 .i{{background:url(data:image/svg+xml,%3Csvg%3E)}}"
            ),
        )
    }

    #[test]
    fn translate_keeps_its_own_reset_beside_transform() -> Result<()> {
        let (css, _directory) = bundled(&[(
            "entry.css",
            ".sheet { transform: none; translate: none; rotate: 0deg; scale: 1; }",
        )])?;
        expect(
            &css,
            ".sheet{translate:none;rotate:0deg;scale:1;transform:none}",
        )
    }

    #[test]
    fn web_client_styles_bundle_with_source_control_at_its_first_import() -> Result<()> {
        let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web");
        let assets = tempfile::tempdir()?;
        let app = bundle(&web.join("app.css"), assets.path())?;
        let hub = bundle(&web.join("hub.css"), assets.path())?;
        for css in [&app, &hub] {
            if css.contains("@import") || css.contains("url(./") {
                return Err("an import or relative URL survived bundling".into());
            }
        }
        // conversation.css imports source-control.css before and after other
        // files; its rules stay once, ahead of SpeechPlayback.css.
        let first = app
            .find(".source-control__files{")
            .ok_or("source control missing")?;
        let speech = app
            .find(".speech-playback{")
            .ok_or("speech playback missing")?;
        if app.matches(".source-control__files{").count() != 1 || first > speech {
            return Err("source-control.css is not at its first import".into());
        }
        let fonts = fs::read_dir(assets.path())?
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| name.ends_with(".woff2"))
            .collect::<Vec<_>>();
        if fonts.len() != 7
            || !fonts
                .iter()
                .all(|font| app.contains(font.as_str()) && hub.contains(font.as_str()))
        {
            return Err(format!("fonts {fonts:?}").into());
        }
        Ok(())
    }
}
