//! Color themes: the palette list the appearance settings offer, and
//! `themes.css`, which maps every palette onto Minarbot's semantic tokens
//! with readable text on every surface.
//!
//! Palettes and the sRGB contrast helpers are adapted from MIT-licensed code
//! (`crates/web/assets/ui/NOTICE.hermes`); the semantic projection and the
//! independent appearance modes from MIT-licensed code (`NOTICE.t3`). See
//! `crates/web/assets/ui/provenance.json` for revisions and source paths.

use super::Result;
use serde::Deserialize;
use serde_json::{json, Value};

const THEMES: &str = include_str!("../../../web/assets/ui/themes.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Palette {
    background: String,
    foreground: String,
    card: String,
    muted: String,
    muted_foreground: String,
    popover: String,
    primary: String,
    primary_foreground: String,
    secondary: String,
    accent: String,
    border: String,
    ring: String,
    destructive: String,
    destructive_foreground: String,
    sidebar_background: String,
    user_bubble: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Theme {
    id: String,
    label: String,
    light: Palette,
    dark: Palette,
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Light,
    Dark,
}

fn themes() -> Result<Vec<Theme>> {
    Ok(serde_json::from_str(THEMES)?)
}

/// The palettes the appearance settings list, in order: `[{ id, label }]`.
pub(super) fn color_themes() -> Result<Value> {
    Ok(themes()?
        .into_iter()
        .map(|theme| json!({ "id": theme.id, "label": theme.label }))
        .collect())
}

fn rgb(value: &str) -> Result<[f64; 3]> {
    let digits = value.strip_prefix('#').unwrap_or(value);
    let channel = |index: usize| -> Result<f64> {
        let part = digits
            .get(index * 2..index * 2 + 2)
            .ok_or_else(|| format!("Invalid palette color {value}."))?;
        Ok(f64::from(u8::from_str_radix(part, 16)?))
    };
    if digits.len() != 6 {
        return Err(format!("Invalid palette color {value}.").into());
    }
    Ok([channel(0)?, channel(1)?, channel(2)?])
}

fn hex(rgb: [f64; 3]) -> String {
    // Channels stay within 0..=255, where `round` matches the browser's `Math.round`.
    rgb.iter()
        .map(|channel| format!("{:02x}", channel.round().clamp(0.0, 255.0) as u8))
        .fold(String::from("#"), |color, channel| color + &channel)
}

fn luminance(value: &str) -> Result<f64> {
    let weights = [0.2126, 0.7152, 0.0722];
    Ok(rgb(value)?
        .iter()
        .map(|channel| channel / 255.0)
        .map(|channel| {
            if channel <= 0.03928 {
                channel / 12.92
            } else {
                ((channel + 0.055) / 1.055).powf(2.4)
            }
        })
        .zip(weights)
        .fold(0.0, |sum, (channel, weight)| sum + channel * weight))
}

fn contrast(a: &str, b: &str) -> Result<f64> {
    let (a, b) = (luminance(a)?, luminance(b)?);
    Ok((a.max(b) + 0.05) / (a.min(b) + 0.05))
}

fn mix(value: &str, target: &str, amount: f64) -> Result<String> {
    let (value, target) = (rgb(value)?, rgb(target)?);
    Ok(hex([0, 1, 2].map(|index| {
        value[index] + (target[index] - value[index]) * amount
    })))
}

fn worst_contrast(value: &str, backgrounds: &[String]) -> Result<f64> {
    backgrounds
        .iter()
        .try_fold(f64::INFINITY, |worst, background| {
            Ok(worst.min(contrast(value, background)?))
        })
}

/// `value` when it reaches `minimum` contrast on every background; otherwise
/// the first 5% step towards black or white, whichever contrasts more, that does.
fn readable(value: &str, backgrounds: &[String], minimum: f64) -> Result<String> {
    if worst_contrast(value, backgrounds)? >= minimum {
        return Ok(value.to_owned());
    }
    let target =
        if worst_contrast("#FFFFFF", backgrounds)? > worst_contrast("#000000", backgrounds)? {
            "#FFFFFF"
        } else {
            "#000000"
        };
    // Accumulates like the original ladder, so the last rung stays below 1.
    let mut amount = 0.05;
    while amount <= 1.0 {
        let candidate = mix(value, target, amount)?;
        if worst_contrast(&candidate, backgrounds)? >= minimum {
            return Ok(candidate);
        }
        amount += 0.05;
    }
    Ok(target.to_owned())
}

fn token_values(palette: &Palette, mode: Mode) -> Result<Vec<(&'static str, String)>> {
    let dark = mode == Mode::Dark;
    let p = palette;
    let mut surfaces = [
        &p.background,
        &p.card,
        &p.sidebar_background,
        &p.popover,
        &p.muted,
        &p.accent,
        &p.secondary,
        &p.user_bubble,
    ]
    .map(String::clone)
    .to_vec();
    // Opaque equivalents of the translucent hover and selection overlays below.
    for base in [&p.background, &p.card, &p.sidebar_background, &p.popover] {
        surfaces.push(mix(base, &p.foreground, f64::from(0x14) / 255.0)?);
    }
    let text = readable(&p.foreground, &surfaces, 4.5)?;
    let secondary = readable(&p.muted_foreground, &surfaces, 4.5)?;
    let brand = p.primary.clone();
    let brand_text = readable(&brand, &surfaces, 4.5)?;
    let on_brand = readable(&p.primary_foreground, std::slice::from_ref(&brand), 4.5)?;
    let link = readable(if dark { "#8AB4F8" } else { "#185ABC" }, &surfaces, 4.5)?;
    let focus = readable(&p.ring, &surfaces, 3.0)?;
    let danger = readable(&p.destructive, &surfaces, 4.5)?;
    let warn = readable(if dark { "#FACC15" } else { "#8A6200" }, &surfaces, 4.5)?;
    let on_warn = if contrast("#141211", &warn)? >= 4.5 {
        "#141211".to_owned()
    } else {
        readable(&p.primary_foreground, std::slice::from_ref(&warn), 4.5)?
    };
    let success = readable(if dark { "#55D68A" } else { "#087443" }, &surfaces, 4.5)?;
    let overlay = |alpha: &str| format!("{}{alpha}", p.foreground);
    // Translucent neutral overlays for hover, selection and fills; opaque accent tints read as heavy blocks.
    Ok(vec![
        ("--color-bg-chrome", p.background.clone()),
        ("--color-bg-sidebar", p.sidebar_background.clone()),
        ("--color-bg-pane", p.card.clone()),
        ("--color-bg-elevated", p.popover.clone()),
        ("--color-bg-active", overlay("14")),
        ("--color-bg-tertiary", overlay("0A")),
        ("--color-bg-hover", overlay("0F")),
        ("--color-bg-secondary-hover", p.secondary.clone()),
        ("--color-bg-secondary-active", p.accent.clone()),
        ("--color-bg-elevated-hover", p.secondary.clone()),
        ("--color-bg-active-solid", p.secondary.clone()),
        ("--color-bg-subtle", p.muted.clone()),
        ("--color-bg-primary-disabled", p.border.clone()),
        ("--color-link", link),
        ("--color-text-primary", text.clone()),
        ("--color-text-secondary", secondary.clone()),
        ("--color-text-tertiary", secondary.clone()),
        ("--color-text-quaternary", secondary.clone()),
        ("--color-icon-secondary", secondary),
        (
            "--color-border-secondary",
            overlay(if dark { "1A" } else { "1F" }),
        ),
        (
            "--color-border-tertiary",
            overlay(if dark { "0F" } else { "14" }),
        ),
        (
            "--color-border-primary",
            readable(&p.border, &surfaces, 3.0)?,
        ),
        ("--color-border-focus", focus),
        ("--color-primary", text.clone()),
        (
            "--color-on-primary",
            readable(&p.background, std::slice::from_ref(&text), 4.5)?,
        ),
        ("--color-bg-primary-hover", text.clone()),
        ("--color-ink", text.clone()),
        ("--color-brand", brand.clone()),
        ("--color-brand-hover", brand.clone()),
        ("--color-brand-text", brand_text.clone()),
        ("--color-brand-soft", p.accent.clone()),
        ("--color-focus-ring", p.accent.clone()),
        ("--color-bubble-agent", p.muted.clone()),
        ("--color-bubble-user", p.user_bubble.clone()),
        ("--bot-bubble", brand.clone()),
        ("--bot-action", brand.clone()),
        ("--bot-action-hover", brand),
        ("--bot-action-soft", p.accent.clone()),
        ("--bot-action-text", brand_text),
        ("--bot-on-action", on_brand),
        (
            "--color-on-danger",
            readable(
                &p.destructive_foreground,
                std::slice::from_ref(&danger),
                4.5,
            )?,
        ),
        ("--color-on-warn", on_warn),
        ("--color-danger", danger.clone()),
        ("--color-danger-hover", danger.clone()),
        ("--color-danger-text", danger.clone()),
        ("--color-danger-bg", mix(&p.background, &danger, 0.1)?),
        ("--color-warn", warn.clone()),
        ("--color-warn-text", warn.clone()),
        ("--color-warn-bg", mix(&p.background, &warn, 0.1)?),
        ("--color-success", success.clone()),
        ("--color-success-text", success.clone()),
        ("--color-success-bg", mix(&p.background, &success, 0.1)?),
        ("--color-code-bg", p.muted.clone()),
        ("--color-code-fg", text),
        (
            "--color-ambient-glow",
            format!("{}{}", p.primary, if dark { "1F" } else { "12" }),
        ),
        (
            "--color-ambient-soft",
            format!("{}{}", p.primary, if dark { "12" } else { "0A" }),
        ),
        (
            "--color-specular-rim",
            if dark {
                "#FFFFFF12".to_owned()
            } else {
                "#FFFFFF99".to_owned()
            },
        ),
    ])
}

/// `themes.css`: one rule per palette for light, dark and the system
/// preference, scoped to the document and to `.theme-preview` swatches.
pub(super) fn theme_styles() -> Result<String> {
    let mut styles = Vec::new();
    for theme in themes()? {
        let id = &theme.id;
        let rule = |mode: Mode, preference: &str| -> Result<String> {
            let palette = if mode == Mode::Dark {
                &theme.dark
            } else {
                &theme.light
            };
            let tokens = token_values(palette, mode)?
                .into_iter()
                .map(|(name, value)| format!("{name}: {value};"))
                .collect::<Vec<_>>()
                .join(" ");
            Ok(format!(
                ":root[data-color-theme='{id}'][data-theme='{preference}'], \
                 .theme-preview[data-color-theme='{id}'][data-theme='{preference}'] {{ {tokens} }}"
            ))
        };
        styles.push(format!(
            "{} {} {} @media (prefers-color-scheme: dark) {{ {} }}",
            rule(Mode::Light, "light")?,
            rule(Mode::Dark, "dark")?,
            rule(Mode::Light, "system")?,
            rule(Mode::Dark, "system")?,
        ));
    }
    Ok(styles.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn theme_styles_match_the_previous_build_byte_for_byte() -> Result<()> {
        // SHA-256 of the generated `themes.css`; update it only for an intended change.
        let expected = "ec1b57761acae4c80ce0b675e5792a0c5db2c377dc25496dfe8c2ea5f73c836e";
        let styles = theme_styles()?;
        let digest = format!("{:x}", Sha256::digest(styles.as_bytes()));
        if digest != expected {
            return Err(format!("themes.css changed: {digest}\n{styles}").into());
        }
        Ok(())
    }

    #[test]
    fn readable_steps_towards_the_stronger_extreme() -> Result<()> {
        let light = ["#FFFFFF".to_owned()];
        let dark = ["#121212".to_owned()];
        // Already readable: unchanged, case and all.
        if readable("#1C1C1C", &light, 4.5)? != "#1C1C1C" {
            return Err("a readable color changed".into());
        }
        // Too light on white: darkened 5% at a time, to #707070. Too dark on
        // #121212: lightened to #858585.
        let darkened = readable("#A0A0A0", &light, 4.5)?;
        if darkened != "#707070" || contrast(&darkened, "#FFFFFF")? < 4.5 {
            return Err(format!("darkened to {darkened}").into());
        }
        let lightened = readable("#444444", &dark, 4.5)?;
        if lightened != "#858585" || contrast(&lightened, "#121212")? < 4.5 {
            return Err(format!("lightened to {lightened}").into());
        }
        Ok(())
    }

    #[test]
    fn color_themes_list_every_palette_in_order() -> Result<()> {
        let ids = color_themes()?
            .as_array()
            .ok_or("not a list")?
            .iter()
            .map(|theme| theme["id"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>();
        let expected = [
            "minarbot",
            "github",
            "catppuccin",
            "everforest",
            "solarized",
            "midnight",
        ];
        if ids != expected {
            return Err(format!("palettes {ids:?}").into());
        }
        Ok(())
    }
}
