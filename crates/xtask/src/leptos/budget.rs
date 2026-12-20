//! Gzip size budgets for the Leptos Wasm.
//!
//! Every visit downloads a route group's primary module, so its budget in
//! `ROUTE_GROUPS` stays tight and may never pass `PRIMARY_CEILING`. The app
//! grows in lazy routes instead: each loads its split chunks when it first
//! opens, within `ROUTE_BUDGET`. Raise a budget only in its own commit that
//! names the feature which needs the bytes; at a ceiling, split the code into
//! smaller lazy views.

use super::{Result, ROUTE_GROUPS};
use std::collections::BTreeMap;

/// Hard limit for any primary module: a phone's first visit pays all of it.
const PRIMARY_CEILING: u64 = 500_000;
/// Gzip bytes of chunks a lazy route may load on top of the primary module.
const ROUTE_BUDGET: u64 = 400_000;
/// Routes that were over `ROUTE_BUDGET` when it was introduced. Split them,
/// then lower their budget or remove their entry.
const HEAVY_ROUTES: [(&str, u64); 3] = [
    ("conversation", 945_000),
    ("details_panel", 790_000),
    ("settings_connections", 430_000),
];
/// The same code measures up to about 15 kB apart on different build hosts,
/// so a heavy route leaves `HEAVY_ROUTES` only once it is this far within
/// `ROUTE_BUDGET` everywhere.
const HEAVY_SLACK: u64 = 25_000;
/// Hard limit for any route, heavy ones included.
const ROUTE_CEILING: u64 = 1_000_000;

const _: () = {
    let mut index = 0;
    while index < ROUTE_GROUPS.len() {
        assert!(
            ROUTE_GROUPS[index].2 <= PRIMARY_CEILING,
            "A primary module budget is above PRIMARY_CEILING: split routes instead."
        );
        index += 1;
    }
    let mut index = 0;
    while index < HEAVY_ROUTES.len() {
        assert!(
            HEAVY_ROUTES[index].1 > ROUTE_BUDGET && HEAVY_ROUTES[index].1 <= ROUTE_CEILING,
            "A HEAVY_ROUTES budget must lie above ROUTE_BUDGET and within ROUTE_CEILING."
        );
        index += 1;
    }
};

pub(super) fn check_primary(name: &str, size: u64, budget: u64) -> Result<()> {
    if size > budget {
        return Err(format!(
            "Leptos {name} Wasm is {size} gzip bytes (budget {budget}). Move \
             code behind a lazy route, or raise the budget in its own commit \
             that names the feature (ceiling {PRIMARY_CEILING})."
        )
        .into());
    }
    Ok(())
}

/// Checks the chunk bytes each lazy route loads against its budget, and that
/// `HEAVY_ROUTES` names only routes that exist and still need their entry.
/// `routes` maps a route to its chunks; `sizes` gives each chunk's gzip bytes.
pub(super) fn check_routes<'a>(
    name: &str,
    routes: impl IntoIterator<Item = (&'a String, &'a Vec<String>)>,
    sizes: &BTreeMap<String, u64>,
) -> Result<()> {
    let routes = routes
        .into_iter()
        .map(|(label, chunks)| {
            let size = chunks.iter().filter_map(|chunk| sizes.get(chunk)).sum();
            (label.as_str(), size)
        })
        .collect::<BTreeMap<_, u64>>();
    for (label, size) in &routes {
        let budget = HEAVY_ROUTES
            .iter()
            .find(|(heavy, _)| heavy == label)
            .map_or(ROUTE_BUDGET, |(_, budget)| *budget);
        if *size > budget {
            return Err(format!(
                "Leptos {name} route {label} loads {size} gzip bytes of chunks \
                 (budget {budget}). Split it into smaller lazy views, or raise \
                 its budget in its own commit that names the feature (ceiling \
                 {ROUTE_CEILING})."
            )
            .into());
        }
    }
    for (label, _) in HEAVY_ROUTES {
        match routes.get(label) {
            None => return Err(format!("Remove {label} from HEAVY_ROUTES: no such route.").into()),
            Some(size) if *size <= ROUTE_BUDGET - HEAVY_SLACK => {
                return Err(format!(
                    "Leptos route {label} now loads {size} gzip bytes, within \
                     ROUTE_BUDGET: remove it from HEAVY_ROUTES."
                )
                .into())
            }
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(routes: &[(&str, &[(&str, u64)])]) -> Result<()> {
        let mut sizes = BTreeMap::new();
        let routes = routes
            .iter()
            .map(|(label, chunks)| {
                for (chunk, size) in *chunks {
                    sizes.insert((*chunk).to_owned(), *size);
                }
                let chunks = chunks.iter().map(|(chunk, _)| (*chunk).to_owned());
                ((*label).to_owned(), chunks.collect::<Vec<_>>())
            })
            .collect::<BTreeMap<_, _>>();
        check_routes("app", &routes, &sizes)
    }

    fn message(result: Result<()>) -> String {
        result
            .err()
            .map(|error| error.to_string())
            .unwrap_or_default()
    }

    const HEAVY: [(&str, &[(&str, u64)]); 3] = [
        ("conversation", &[("conversation", 900_000)]),
        (
            "details_panel",
            &[("details_panel", 500_000), ("shared", 100_000)],
        ),
        ("settings_connections", &[("settings_connections", 410_000)]),
    ];

    #[test]
    fn routes_within_budget_pass() -> Result<()> {
        let mut routes = HEAVY.to_vec();
        routes.push(("memory", &[("memory", 300_000), ("shared", 100_000)]));
        check(&routes)
    }

    #[test]
    fn a_route_over_its_budget_names_the_route_and_the_fix() {
        let mut routes = HEAVY.to_vec();
        routes.push(("memory", &[("memory", 350_000), ("shared", 100_000)]));
        let error = message(check(&routes));
        assert!(
            error.contains("route memory loads 450000 gzip bytes"),
            "{error}"
        );
        assert!(error.contains("budget 400000"), "{error}");
        assert!(error.contains("lazy views"), "{error}");
    }

    #[test]
    fn a_heavy_route_keeps_its_own_budget() {
        let mut routes = HEAVY.to_vec();
        routes[0] = ("conversation", &[("conversation", 950_000)]);
        let error = message(check(&routes));
        assert!(error.contains("route conversation"), "{error}");
        assert!(error.contains("budget 945000"), "{error}");
    }

    #[test]
    fn heavy_routes_must_still_exist_and_still_be_heavy() {
        let error = message(check(&HEAVY[1..]));
        assert!(error.contains("Remove conversation"), "{error}");
        let mut routes = HEAVY.to_vec();
        routes[2] = ("settings_connections", &[("settings_connections", 390_000)]);
        assert!(
            check(&routes).is_ok(),
            "a route near the budget keeps its entry"
        );
        routes[2] = ("settings_connections", &[("settings_connections", 370_000)]);
        let error = message(check(&routes));
        assert!(error.contains("remove it from HEAVY_ROUTES"), "{error}");
    }

    #[test]
    fn the_primary_module_reports_its_ceiling() {
        assert!(check_primary("app", 460_000, 460_000).is_ok());
        let error = message(check_primary("app", 460_001, 460_000));
        assert!(error.contains("budget 460000"), "{error}");
        assert!(error.contains("ceiling 500000"), "{error}");
    }
}
