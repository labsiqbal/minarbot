//! Agent mascots: a shape and a color from `avatar-looks.json` with eyes.
//! An agent without its own picture shows the mascot its name picks, so each
//! agent keeps one recognizable face.

use leptos::prelude::*;
use serde::Deserialize;

pub const EYES: &str =
    "M43 49a3.5 3.5 0 0 0-7 0v5a3.5 3.5 0 0 0 7 0ZM64 49a3.5 3.5 0 0 0-7 0v5a3.5 3.5 0 0 0 7 0Z";

#[derive(Deserialize, Default)]
pub struct Looks {
    pub shapes: Vec<Shape>,
    pub colors: Vec<Color>,
}

#[derive(Deserialize)]
pub struct Shape {
    pub name: String,
    pub path: String,
}

#[derive(Deserialize)]
pub struct Color {
    pub name: String,
    pub fill: String,
}

pub fn looks() -> &'static Looks {
    static LOOKS: std::sync::OnceLock<Looks> = std::sync::OnceLock::new();
    LOOKS.get_or_init(|| {
        serde_json::from_str(include_str!("../assets/ui/avatar-looks.json")).unwrap_or_default()
    })
}

/// Indexes into [`looks`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub shape: usize,
    pub color: usize,
}

impl Look {
    /// The look `name` picks: the same name always gets the same mascot.
    pub fn of(name: &str) -> Self {
        let (shapes, colors) = (looks().shapes.len().max(1), looks().colors.len().max(1));
        // FNV-1a over the trimmed, lowercased name.
        let hash = name
            .trim()
            .to_lowercase()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
        Self {
            shape: (hash % shapes as u64) as usize,
            color: (hash / shapes as u64 % colors as u64) as usize,
        }
    }
}

/// `look` as an SVG of `size` pixels, or filling its avatar without a size.
pub fn svg(look: Look, size: Option<u32>) -> impl IntoView {
    let shape = looks()
        .shapes
        .get(look.shape)
        .map_or("", |shape| shape.path.as_str());
    let color = looks()
        .colors
        .get(look.color)
        .map_or("", |color| color.fill.as_str());
    let size = size.map_or_else(|| "100%".to_owned(), |size| size.to_string());
    view! { <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width=size.clone() height=size aria-hidden="true">
        <path d=shape fill=color></path><path d=EYES fill="#1C1C1C"></path>
    </svg> }
}

/// The default face of an agent named `name`, filling its avatar.
pub fn face(name: &str) -> AnyView {
    svg(Look::of(name), None).into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_always_picks_the_same_look_and_names_spread() {
        assert_eq!(Look::of("Coder"), Look::of("  coder "));
        let picked: std::collections::HashSet<_> =
            ["Coder", "Writer", "Planner", "Reviewer", "Guide", "Ops"]
                .iter()
                .map(|name| {
                    let look = Look::of(name);
                    (look.shape, look.color)
                })
                .collect();
        assert!(picked.len() >= 5, "{picked:?}");
        for name in ["", "A", "Minarbot Guide"] {
            let look = Look::of(name);
            assert!(look.shape < looks().shapes.len() && look.color < looks().colors.len());
        }
    }
}
