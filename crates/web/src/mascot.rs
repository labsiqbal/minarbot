//! Agent mascots: Vulpine-lineage sculptural animal crests and palettes.
//! An agent without its own picture shows the familiar its name picks, so each
//! agent keeps one recognizable face.

use leptos::prelude::*;

const BACKDROP: &str = "#161311";
const RUFF_FILL: &str = "#F5EFE6";
const EYE_FILL: &str = "#FFFDF9";
const DEFAULT_EYES: &str =
    "M28 52C33 52 38 54 42 58C37 58 32 56 28 52ZM72 52C67 52 62 54 58 58C63 58 68 56 72 52Z";

pub struct Looks {
    pub shapes: &'static [Shape],
    pub colors: &'static [Color],
}

pub struct Shape {
    pub name: &'static str,
    pub crown: &'static str,
    pub ruff: &'static str,
    pub cut: &'static str,
    pub eyes: &'static str,
}

pub struct Color {
    pub name: &'static str,
    pub fill: &'static str,
}

static SHAPES: [Shape; 16] = [
    Shape { name: "Vulpine", crown: "M50 33C42 33 33 22 21 14C17 28 15 42 16 52C27 47 38 49 45 57L50 77L55 57C62 49 73 47 84 52C85 42 83 28 79 14C67 22 57 33 50 33Z", ruff: "M16 55C26 53 37 56 43 63L50 85L57 63C63 56 74 53 84 55C77 70 64 80 50 85C36 80 23 70 16 55Z", cut: "M25 23C23 32 23 39 24 44C28 42 33 42 38 43C34 36 29 28 25 23ZM75 23C77 32 77 39 76 44C72 42 67 42 62 43C66 36 71 28 75 23ZM46 78L50 85L54 78L50 76Z", eyes: DEFAULT_EYES },
    Shape { name: "Lynx", crown: "M50 34C42 34 34 25 24 18L21 10L19 19C16 31 16 42 17 51C27 47 38 48 44 56L50 73L56 56C62 48 73 47 83 51C84 42 84 31 81 19L79 10L76 18C66 25 57 34 50 34Z", ruff: "M12 55C23 52 35 55 41 63L50 82L59 63C65 55 77 52 88 55L80 63L86 68C75 77 63 82 50 84C37 82 25 77 14 68L20 63Z", cut: "M25 25C24 32 23 39 24 44C29 42 33 42 37 43C34 36 29 29 25 25ZM75 25C76 32 77 39 76 44C71 42 67 42 63 43C66 36 71 29 75 25ZM46 75L50 80L54 75L50 72Z", eyes: DEFAULT_EYES },
    Shape { name: "Wolf", crown: "M50 30C44 30 36 22 27 14C22 26 19 40 20 51C28 48 38 50 43 57L46 76L50 79L54 76L57 57C62 50 72 48 80 51C81 40 78 26 73 14C64 22 56 30 50 30Z", ruff: "M19 55C27 54 36 57 41 64L45 83L50 86L55 83L59 64C64 57 73 54 81 55C77 70 65 81 50 86C35 81 23 70 19 55Z", cut: "M28 23C26 30 26 38 26 43C30 42 35 42 38 43C36 36 32 28 28 23ZM72 23C74 30 74 38 74 43C70 42 65 42 62 43C64 36 68 28 72 23ZM45 78L50 84L55 78L50 76Z", eyes: DEFAULT_EYES },
    Shape { name: "Owl", crown: "M50 28C41 28 30 19 17 16C18 26 20 34 24 39L20 41C29 37 40 40 46 49L50 70L54 49C60 40 71 37 80 41L76 39C80 34 82 26 83 16C70 19 59 28 50 28Z", ruff: "M20 45C22 63 34 78 50 86C66 78 78 63 80 45C74 57 63 68 50 75C37 68 26 57 20 45Z", cut: "", eyes: "M29 45C34 44 40 46 43 51C38 52 32 50 29 45ZM71 45C66 44 60 46 57 51C62 52 68 50 71 45Z" },
    Shape { name: "Falcon", crown: "M50 18C34 18 22 29 20 47C29 43 39 45 45 53L50 73L55 53C61 45 71 43 80 47C78 29 66 18 50 18Z", ruff: "M20 52C28 50 36 52 41 58L37 70C41 76 45 81 50 85C55 81 59 76 63 70L59 58C64 52 72 50 80 52C75 68 64 79 50 85C36 79 25 68 20 52Z", cut: "M29 59L35 57L32 69L26 65ZM71 59L65 57L68 69L74 65Z", eyes: "M28 48C34 47 39 49 43 54C38 54 32 52 28 48ZM72 48C66 47 61 49 57 54C62 54 68 52 72 48Z" },
    Shape { name: "Panther", crown: "M50 29C43 29 36 24 29 20C21 20 18 28 19 40C18 46 18 52 20 57C29 52 39 54 45 61L50 74L55 61C61 54 71 52 80 57C82 52 82 46 81 40C82 28 79 20 71 20C64 24 57 29 50 29Z", ruff: "M23 62C30 60 38 62 43 68L50 82L57 68C62 62 70 60 77 62C72 74 62 81 50 83C38 81 28 74 23 62Z", cut: "M26 27C24 30 24 35 26 38C29 36 32 36 36 36C33 32 30 28 26 27ZM74 27C76 30 76 35 74 38C71 36 68 36 64 36C67 32 70 28 74 27ZM45 74L50 80L55 74L50 72Z", eyes: DEFAULT_EYES },
    Shape { name: "Raven", crown: "M50 15C37 16 26 27 22 43L18 51C28 47 38 49 44 57L50 84L56 57C62 49 72 47 82 51L78 43C74 27 63 16 50 15Z", ruff: "M20 57C28 55 36 57 42 64L50 86L58 64C64 57 72 55 80 57C75 71 64 80 50 85C36 80 25 71 20 57Z", cut: "M50 54L52 76L50 82L48 76Z", eyes: DEFAULT_EYES },
    Shape { name: "Stag", crown: "M37 13L32 13L34 26L24 20L21 23L30 32L20 36L22 41L37 39C32 44 27 49 23 55C32 52 40 54 45 61L50 79L55 61C60 54 68 52 77 55C73 49 68 44 63 39L78 41L80 36L70 32L79 23L76 20L66 26L68 13L63 13L60 34C57 36 53 37 50 37C47 37 43 36 40 34Z", ruff: "M24 60C32 59 39 61 43 68L50 85L57 68C61 61 68 59 76 60C71 73 62 81 50 85C38 81 29 73 24 60Z", cut: "M46 80L50 85L54 80L50 78Z", eyes: DEFAULT_EYES },
    Shape { name: "Bear", crown: "M50 27C44 27 38 29 34 32C30 22 21 20 17 28C14 33 16 39 21 42C18 47 18 51 19 55C28 51 38 53 44 60L50 75L56 60C62 53 72 51 81 55C82 51 82 47 79 42C84 39 86 33 83 28C79 20 70 22 66 32C62 29 56 27 50 27Z", ruff: "M21 59C30 57 38 59 43 65L50 84L57 65C62 59 70 57 79 59C75 73 64 82 50 84C36 82 25 73 21 59Z", cut: "M24 29C22 29 20 32 22 35C24 38 27 38 29 36C29 32 27 29 24 29ZM76 29C78 29 80 32 78 35C76 38 73 38 71 36C71 32 73 29 76 29ZM44 75L50 82L56 75L50 73Z", eyes: DEFAULT_EYES },
    Shape { name: "Badger", crown: "M50 19C43 19 36 21 30 25L38 46L45 61L50 76L55 61L62 46L70 25C64 21 57 19 50 19Z", ruff: "M26 26C19 34 16 46 18 57C25 72 36 81 50 84C64 81 75 72 82 57C84 46 81 34 74 26L67 43L57 66L50 84L43 66L33 43Z", cut: "M23 45C29 43 36 46 41 53L37 61C30 59 24 55 21 50ZM77 45C71 43 64 46 59 53L63 61C70 59 76 55 79 50ZM45 77L50 83L55 77L50 74Z", eyes: "M27 50C32 49 37 51 39 55C35 55 30 53 27 50ZM73 50C68 49 63 51 61 55C65 55 70 53 73 50Z" },
    Shape { name: "Eagle", crown: "M50 16L43 21L35 18C25 23 20 33 18 45L14 50L22 52C30 47 40 49 45 57L50 78L55 57C60 49 70 47 78 52L86 50L82 45C80 33 75 23 65 18L57 21Z", ruff: "M20 57C28 54 37 56 42 63L50 85L57 63C63 56 72 54 80 57C75 71 64 81 50 85C36 81 25 71 20 57Z", cut: "M32 27L40 34L37 36L28 31ZM68 27L60 34L63 36L72 31ZM50 55L52 72L50 77L48 72Z", eyes: DEFAULT_EYES },
    Shape { name: "Jackal", crown: "M50 36C45 36 39 25 30 11C24 26 22 41 22 53C30 50 39 52 45 60L50 80L55 60C61 52 70 50 78 53C78 41 76 26 70 11C61 25 55 36 50 36Z", ruff: "M22 58C29 56 37 59 42 66L50 86L57 66C63 59 71 56 78 58C74 71 63 81 50 86C37 81 26 71 22 58Z", cut: "M31 21C28 30 28 39 28 46C32 44 36 44 39 46C37 37 34 28 31 21ZM69 21C72 30 72 39 72 46C68 44 64 44 61 46C63 37 66 28 69 21ZM47 81L50 86L53 81L50 79Z", eyes: DEFAULT_EYES },
    Shape { name: "Lion", crown: "M50 12L60 17L72 15L77 25L86 33L84 45L87 55L78 63C70 55 61 55 55 62L50 75L45 62C39 55 30 55 22 63L13 55L16 45L14 33L23 25L28 15L40 17Z", ruff: "M24 63C31 61 39 63 43 69L50 84L57 69C61 63 69 61 76 63C72 74 62 82 50 84C38 82 28 74 24 63Z", cut: "M30 24C25 27 23 34 24 41L28 40C27 35 29 30 33 27ZM70 24C75 27 77 34 76 41L72 40C73 35 71 30 67 27ZM41 22L50 26L59 22L50 29ZM45 76L50 82L55 76L50 73Z", eyes: DEFAULT_EYES },
    Shape { name: "Hawk", crown: "M50 13L56 23L66 18L66 28L78 27L73 38L82 45C73 42 62 45 56 53L50 76L44 53C38 45 27 42 18 45L27 38L22 27L34 28L34 18L44 23Z", ruff: "M18 54C27 52 36 54 42 61L50 85L58 61C64 54 73 52 82 54C76 69 64 80 50 85C36 80 24 69 18 54Z", cut: "", eyes: "M28 49C33 48 39 50 42 54C37 55 32 53 28 49ZM72 49C67 48 61 50 57 54C63 55 68 53 72 49Z" },
    Shape { name: "Sabre", crown: "M50 27C43 27 36 23 28 18C20 18 16 27 18 39C16 46 16 51 18 54C28 50 38 52 44 60L50 75L56 60C62 52 72 50 82 54C84 51 84 46 82 39C84 27 80 18 72 18C64 23 57 27 50 27Z", ruff: "M18 57C27 55 36 57 42 64L50 84L58 64C64 57 73 55 82 57C77 72 65 82 50 84C35 82 23 72 18 57Z", cut: "M25 25C23 28 23 33 25 37C28 35 32 34 35 35C32 30 29 26 25 25ZM75 25C77 28 77 33 75 37C72 35 68 34 65 35C68 30 71 26 75 25ZM40 34L50 38L60 34L50 41ZM43 42L50 46L57 42L50 49ZM21 64L34 63L30 68L23 68ZM79 64L66 63L70 68L77 68ZM45 75L50 81L55 75L50 73Z", eyes: DEFAULT_EYES },
    Shape { name: "Drake", crown: "M50 30L45 21L42 29C35 26 26 19 18 12C20 24 22 33 25 39L16 42L22 49C31 46 40 48 45 56L50 77L55 56C60 48 69 46 78 49L84 42L75 39C78 33 80 24 82 12C74 19 65 26 57 29L55 21Z", ruff: "M15 54L22 62L18 68C26 77 38 83 50 86C62 83 74 77 82 68L78 62L85 54C75 52 64 55 57 62L50 82L42 62C36 55 25 52 15 54Z", cut: "M50 43L52 62L50 73L48 62Z", eyes: DEFAULT_EYES },
];

static COLORS: [Color; 10] = [
    Color {
        name: "Terracotta",
        fill: "#E47A47",
    },
    Color {
        name: "Moonlight",
        fill: "#8E9BF0",
    },
    Color {
        name: "Amber",
        fill: "#E5A93C",
    },
    Color {
        name: "Jade",
        fill: "#38B889",
    },
    Color {
        name: "Crimson",
        fill: "#DC5B57",
    },
    Color {
        name: "Glacier",
        fill: "#4BA3E3",
    },
    Color {
        name: "Amethyst",
        fill: "#A37CE8",
    },
    Color {
        name: "Copper",
        fill: "#C78758",
    },
    Color {
        name: "Sage",
        fill: "#68B37B",
    },
    Color {
        name: "Platinum",
        fill: "#9AA5B8",
    },
];

static LOOKS: Looks = Looks {
    shapes: &SHAPES,
    colors: &COLORS,
};

pub fn looks() -> &'static Looks {
    &LOOKS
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
        let (shapes, colors) = (SHAPES.len(), COLORS.len());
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

pub fn markup(look: Look, size: u32) -> Option<String> {
    let shape = SHAPES.get(look.shape)?;
    let color = COLORS.get(look.color)?.fill;
    let cut = if shape.cut.is_empty() {
        String::new()
    } else {
        format!(r#"<path d="{}" fill="{BACKDROP}"/>"#, shape.cut)
    };
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="{size}" height="{size}"><circle cx="50" cy="50" r="50" fill="{BACKDROP}"/><path d="{}" fill="{RUFF_FILL}"/><path d="{}" fill="{color}"/>{cut}<path d="{}" fill="{EYE_FILL}"/></svg>"#,
        shape.ruff, shape.crown, shape.eyes
    ))
}

/// `look` as an SVG of `size` pixels, or filling its avatar without a size.
pub fn svg(look: Look, size: Option<u32>) -> impl IntoView {
    let shape = SHAPES.get(look.shape);
    let ruff = shape.map_or("", |s| s.ruff);
    let crown = shape.map_or("", |s| s.crown);
    let cut = shape.map_or("", |s| s.cut);
    let eyes = shape.map_or("", |s| s.eyes);
    let color = COLORS.get(look.color).map_or("", |c| c.fill);
    let size = size.map_or_else(|| "100%".to_owned(), |s| s.to_string());
    view! {
        <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width=size.clone() height=size aria-hidden="true">
            <circle cx="50" cy="50" r="50" fill=BACKDROP></circle>
            <path d=ruff fill=RUFF_FILL></path>
            <path d=crown fill=color></path>
            {(!cut.is_empty()).then(|| view! { <path d=cut fill=BACKDROP></path> })}
            <path d=eyes fill=EYE_FILL></path>
        </svg>
    }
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
        assert_eq!(looks().shapes.len(), 16);
        assert_eq!(looks().colors.len(), 10);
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
            assert!(markup(look, 256).is_some());
        }
    }
}
