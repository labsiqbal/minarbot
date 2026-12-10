use super::*;

#[cfg(test)]
pub fn fixture_build(root: &Path, options: Value) -> Result<Info> {
    let repository = options["repository"].as_str().map_or(root, Path::new);
    let source = options["source"]
        .as_str()
        .map(PathBuf::from)
        .unwrap_or_else(|| repository.join("app"));
    let releases = options["releases"]
        .as_str()
        .ok_or("Missing releases directory")?;
    let issues = match options.get("issues") {
        None => Vec::new(),
        Some(value) => value
            .as_array()
            .ok_or("Invalid issues")?
            .iter()
            .map(|n| {
                n.as_u64()
                    .filter(|n| (1..=9_007_199_254_740_991).contains(n))
                    .ok_or("Invalid issues")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?,
    };
    let mut seen = BTreeSet::new();
    let local = Local {
        root: repository,
        scripts_root: root,
        source: &source,
        releases: Path::new(releases),
        allow_dirty: options["allowDirty"] == true,
        notes: options["notes"].as_str(),
        issues: issues
            .into_iter()
            .filter(|issue| seen.insert(*issue))
            .collect(),
        build: options["build"] != false,
        local_gates: options["localGates"] == true,
    };
    local.build_since(None, None)
}

#[cfg(test)]
pub fn fixture_parse(value: Value) -> Result<Info> {
    if let Some(issues) = value.get("issues") {
        if !issues.is_array()
            || issues
                .as_array()
                .into_iter()
                .flatten()
                .any(|issue| issue.as_u64().is_none())
        {
            return Err("Invalid release issues.".into());
        }
    }
    let info = serde_json::from_value(value)?;
    validate(&info)?;
    Ok(info)
}
