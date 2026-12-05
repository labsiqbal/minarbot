use super::{bundle, scan::imports, Bundle};
use crate::Result;
use std::{fs, path::Path};

fn specifiers(source: &str) -> Result<Vec<String>> {
    Ok(imports(source)?
        .into_iter()
        .map(|import| import.specifier)
        .collect())
}

fn write(directory: &Path, files: &[(&str, &str)]) -> Result<()> {
    for (path, source) in files {
        let path = directory.join(path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, source)?;
    }
    Ok(())
}

fn read(assets: &Path, url: &str) -> Result<String> {
    let name = url
        .strip_prefix("/_leptos/assets/")
        .ok_or("asset outside /_leptos/assets/")?;
    Ok(fs::read_to_string(assets.join(name))?)
}

fn name(bundle: &Bundle, prefix: &str) -> Result<String> {
    bundle
        .files
        .iter()
        .find_map(|url| {
            url.strip_prefix("/_leptos/assets/")
                .filter(|name| name.starts_with(&format!("{prefix}.")))
        })
        .map(str::to_owned)
        .ok_or_else(|| format!("no asset named {prefix}").into())
}

#[test]
fn finds_static_dynamic_and_re_export_specifiers() -> Result<()> {
    let source = r#"import init, { mount } from "./app.js";
import './side.js';
export * from './chunks.js';
export { a as b } from "../up.js";
const lazy = () => import('./lazy.js');
import { importModule } from '/_leptos/novnc-1.7.0/core/rfb.js';
"#;
    let found = specifiers(source)?;
    if found
        != [
            "./app.js",
            "./side.js",
            "./chunks.js",
            "../up.js",
            "./lazy.js",
            "/_leptos/novnc-1.7.0/core/rfb.js",
        ]
    {
        return Err(format!("specifiers: {found:?}").into());
    }
    for import in imports(source)? {
        if source[import.range.clone()] != import.specifier {
            return Err(format!("range of {}", import.specifier).into());
        }
    }
    Ok(())
}

#[test]
fn ignores_import_text_in_comments_strings_templates_and_regexes() -> Result<()> {
    let source = r#"// import './comment.js';
/* import "./block.js" */
const text = "import './string.js'";
const quoted = 'from "./quoted.js"';
const template = `import('./template.js') ${ { a: `import "./nested.js"` }.a } from './tail.js'`;
const pattern = /import '\.\/regex.js'[/']/g;
const ratio = width / 2 / height;
const items = Array.from('ab');
module.import('./method.js');
export function importModule(url) { return import(/* runtime URL */ url); }
const glue = import.meta.url;
"#;
    let found = specifiers(source)?;
    if !found.is_empty() {
        return Err(format!("found {found:?}").into());
    }
    Ok(())
}

#[test]
fn rejects_dynamic_imports_built_from_relative_text() -> Result<()> {
    let error = match imports("import('./chunk-' + name + '.js');") {
        Ok(found) => return Err(format!("accepted {found:?}").into()),
        Err(error) => error.to_string(),
    };
    if !error.contains("not a plain string") {
        return Err(error.into());
    }
    if imports("const a = `${b`").is_ok() {
        return Err("accepted an unterminated template".into());
    }
    Ok(())
}

#[test]
fn rewrites_relative_specifiers_and_names_a_cycle_with_one_group_hash() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let assets = tempfile::tempdir()?;
    write(
        directory.path(),
        &[
            (
                "app-start.js",
                "const glue = await import('./app.js');\nawait fetch('/_leptos/assets/app.0123456789abcdef.wasm');\n",
            ),
            (
                "app.js",
                "import * as chunks from \"./app-chunks.js\";\nimport { importModule } from './snippets/minarbot-web-9f8e/inline0.js';\nexport { chunks, importModule };\n",
            ),
            ("app-chunks.js", "import { table } from './app.js';\nexport const load = () => table;\n"),
            (
                "snippets/minarbot-web-9f8e/inline0.js",
                "export function importModule(url) { return import(url); }\nimport '/_leptos/novnc-1.7.0/core/rfb.js';\n",
            ),
        ],
    )?;
    let bundle = bundle(directory.path(), "app-start.js", assets.path())?;
    if bundle.files.len() != 4 {
        return Err(format!("files: {:?}", bundle.files).into());
    }
    let start = name(&bundle, "app-start")?;
    let hash = start
        .strip_prefix("app-start.")
        .and_then(|rest| rest.strip_suffix(".js"))
        .ok_or("start name")?;
    if hash.len() != 16 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(format!("hash {hash}").into());
    }
    if bundle.entry != format!("/_leptos/assets/{start}") {
        return Err(format!("entry {}", bundle.entry).into());
    }
    for url in &bundle.files {
        if !url.ends_with(&format!(".{hash}.js")) {
            return Err(format!("{url} does not carry the group hash").into());
        }
    }
    let glue = name(&bundle, "app")?;
    let chunks = name(&bundle, "app-chunks")?;
    let snippet = name(&bundle, "snippets-minarbot-web-9f8e-inline0")?;
    let start_text = read(assets.path(), &bundle.entry)?;
    if !start_text.contains(&format!("import('./{glue}')"))
        || !start_text.contains("'/_leptos/assets/app.0123456789abcdef.wasm'")
    {
        return Err(start_text.into());
    }
    let glue_text = read(assets.path(), &format!("/_leptos/assets/{glue}"))?;
    if !glue_text.contains(&format!("from \"./{chunks}\""))
        || !glue_text.contains(&format!("from './{snippet}'"))
    {
        return Err(glue_text.into());
    }
    let chunks_text = read(assets.path(), &format!("/_leptos/assets/{chunks}"))?;
    if !chunks_text.contains(&format!("from './{glue}'")) {
        return Err(chunks_text.into());
    }
    let snippet_text = read(assets.path(), &format!("/_leptos/assets/{snippet}"))?;
    if !snippet_text.contains("import '/_leptos/novnc-1.7.0/core/rfb.js'") {
        return Err(snippet_text.into());
    }
    // Any change to any module renames the whole group.
    fs::write(
        directory
            .path()
            .join("snippets/minarbot-web-9f8e/inline0.js"),
        "export function importModule(url) { return import(url); }\n",
    )?;
    let changed = super::bundle(directory.path(), "app-start.js", assets.path())?;
    if changed.entry == bundle.entry {
        return Err("a changed snippet kept the start script's name".into());
    }
    Ok(())
}

#[test]
fn rejects_missing_bare_and_escaping_modules() -> Result<()> {
    let assets = tempfile::tempdir()?;
    for (source, message) in [
        (
            "import './missing.js';",
            "imports missing module ./missing.js",
        ),
        ("import 'marked';", "which no browser can resolve"),
        ("import '../../outside.js';", "outside the bundle"),
    ] {
        let directory = tempfile::tempdir()?;
        write(directory.path(), &[("start.js", source)])?;
        match bundle(directory.path(), "start.js", assets.path()) {
            Ok(_) => return Err(format!("accepted {source}").into()),
            Err(error) if error.to_string().contains(message) => {}
            Err(error) => return Err(format!("{source}: {error}").into()),
        }
    }
    Ok(())
}

#[test]
fn drops_comments_and_indentation_but_keeps_line_breaks_and_literals() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let assets = tempfile::tempdir()?;
    let source = "// header\nexport function f(a) {\n    /* note */ return a  /\n        2; // tail\n}\nconst s = \"keep   spaces // here\";\nconst t = `keep\n   indent ${ a  /* inside */ }`;\nconst r = /  +\\/\\/ /g;\n";
    write(directory.path(), &[("start.js", source)])?;
    let bundle = bundle(directory.path(), "start.js", assets.path())?;
    let written = read(assets.path(), &bundle.entry)?;
    let expected = "\nexport function f(a) {\nreturn a /\n2;\n}\nconst s = \"keep   spaces // here\";\nconst t = `keep\n   indent ${ a }`;\nconst r = /  +\\/\\/ /g;\n";
    if written != expected {
        return Err(format!("compacted to {written:?}").into());
    }
    Ok(())
}
