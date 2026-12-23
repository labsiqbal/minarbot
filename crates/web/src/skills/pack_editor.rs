use super::*;

pub(super) fn pack_members(state: Library) -> impl IntoView {
    let cursor = Cursor::new(Vec::new());
    let library = query::<Page>(move || {
        state
            .journal
            .endpoint(&format!("{SKILLS}{}", cursor_query(cursor)))
    });
    let chosen = RwSignal::new(String::new());
    let version = RwSignal::new("1".to_owned());
    let members = Signal::derive(move || {
        state.editor.with(|row| {
            row.as_ref()
                .map_or_else(Vec::new, |row| row.members.clone())
        })
    });
    let refresh = UiAction::new(move |()| {
        chosen.set(String::new());
        library.reload.run(());
    });
    let add = UiAction::new(move |()| {
        let id = chosen.get_untracked();
        let Some(version) = version.with_untracked(|version| {
            version
                .parse::<u64>()
                .ok()
                .filter(|version| (1..(1 << 53)).contains(version))
        }) else {
            return;
        };
        if id.is_empty() || members.with_untracked(|members| members.len() >= 64) || state.locked()
        {
            return;
        }
        let path = state
            .journal
            .endpoint(&format!("{SKILLS}/{}?version={version}", encode(&id)));
        state.working.set(true);
        state.error.set(String::new());
        spawn_local(async move {
            let result = api::read::<Asset>(&path).await;
            if state.working.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(skill) => state.editor.update(|row| {
                    if let Some(row) = row {
                        row.members.retain(|row| row.skill != id);
                        row.members.push(Member {
                            skill: skill.id,
                            version: skill.revision,
                            name: skill.name,
                            description: skill.description,
                            content: skill.content,
                        });
                    }
                }),
                Err(message) => state.error.set(message),
            }
        });
    });
    view! {
        <Section title="Skills">
            <Show when=move || members.with(Vec::is_empty) fallback=move || view! {
                <div class="k-card">
                    <For each=move || members.get() key=|row| (row.skill.clone(), row.version) children=move |row| {
                        let id = StoredValue::new(row.skill);
                        let name = row.name.clone();
                        let remove = UiAction::new(move |()| state.editor.update(|row| {
                            if let Some(row) = row { row.members.retain(|row| id.with_value(|id| id != &row.skill)); }
                        }));
                        view! { <Row title=row.name.clone()
                            meta=Box::new(move || view! { <Badge>{format!("Version {}", row.version)}</Badge> }.into_any())
                            trailing=Box::new(move || view! { <Menu label=format!("Menu {name}") disabled=move || state.locked()
                                items=vec![MenuItem::new("Remove from draft", remove).danger()] /> }.into_any())>
                            <Disclosure title=format!("Review instructions for {}", row.name)>
                                <p class="k-field__hint">{row.description}</p><Code label=format!("Instructions for {}", row.name) text=row.content />
                            </Disclosure>
                        </Row> }
                    } />
                </div>
            }><Empty title="No skills" icon="file" /></Show>
        </Section>
        <ErrorNotice error=library.error.into() retry=library.reload />
        <div class="k-grid-2">
            <Field label="Skill from library" name="pack-skill">
                <Select name="pack-skill" value=chosen.into() disabled=move || state.locked()
                    options=Signal::derive(move || {
                        let rows = library.data.get().map_or_else(Vec::new, |data| data.rows);
                        std::iter::once((String::new(), "Choose skill".into())).chain(rows.into_iter().map(|row| (row.id, row.name))).collect()
                    }) change=Callback::new(move |value: String| {
                        let current = library.data.with_untracked(|data| data.as_ref().and_then(|data| data.rows.iter().find(|row| row.id == value)).map_or(1, |row| row.revision));
                        chosen.set(value);
                        version.set(current.to_string());
                    }) />
            </Field>
            <Field label="Skill version" name="pack-skill-version"><input class="k-input" id="pack-skill-version" name="version" type="number"
                min="1" step="1" prop:value=version on:input=move |event| version.set(event_target_value(&event)) /></Field>
        </div>
        <div class="k-inline">
            <Button label="Add skill" size="sm" click=add disabled=move || state.locked() || chosen.with(String::is_empty) || members.with(|rows| rows.len() >= 64) />
            <Pager cursor=cursor next=Signal::derive(move || library.data.get().and_then(|data| data.next_after))
                previous_label="Previous library page" next_label="Next library page" refresh=refresh disabled=move || state.locked() />
        </div>
    }
}

pub(super) fn pack_binding(
    state: Library,
    existing: bool,
    name: String,
    version: u64,
) -> impl IntoView {
    let name = StoredValue::new(name);
    view! {
        <Section title="Agent" actions=Box::new(move || agent_select(state, "pack-agent", "Agent").into_any())>
            {if existing { view! {
                <div class="k-card">
                    {move || {
                        let binding = state.binding.data.get();
                        let no_agent = state.agent.with(String::is_empty);
                        let active = binding.as_ref().and_then(|row| row.as_ref()).filter(|row| row.removed == 0)
                            .map(|row| (row.version, row.enabled != 0));
                        let disabled = move || state.locked() || state.agent.with(String::is_empty) || state.binding.busy.get() || state.binding.data.with(Option::is_none);
                        let details = if no_agent {
                            "No agents yet".into_any()
                        } else if let Some((version, enabled)) = active {
                            view! { <Badge>{format!("Installed version {version}")}</Badge>
                                <Badge>{if enabled { "Active" } else { "Inactive" }}</Badge> }.into_any()
                        } else if binding.is_none() {
                            view! { <span role="status">"Loading installation…"</span> }.into_any()
                        } else { "Not installed on any agent yet".into_any() };
                        let enabled = active.is_some_and(|(_, enabled)| enabled);
                        let show = active.is_some();
                        let install = UiAction::new(move |()| state.bind(true, false));
                        let mut items = vec![MenuItem { label: format!("Install v{version}"), action: install, disabled: Signal::derive(disabled), danger: false }];
                        if show { items.push(MenuItem::new("Remove entire pack", UiAction::new(move |()| state.bind(false, true))).danger()); }
                        view! {
                            <Row title=name.get_value() meta=Box::new(move || details) trailing=Box::new(move || view! {
                                {(!show && !no_agent && binding.is_some()).then(|| view! {
                                    <Button label=format!("Install v{version}") variant="brand" size="sm" disabled=disabled click=install />
                                })}
                                {show.then(|| view! { <Switch label="Disable entire pack" checked=enabled disabled=move || disabled() || !enabled
                                    change=Callback::new(move |_| state.bind(false, false)) /> })}
                                <Menu label="Pack installation actions" disabled=move || state.locked() items=items />
                            }.into_any()) />
                        }
                    }}
                </div>
            }.into_any() } else { view! { <div><Badge>"Save before installing"</Badge></div> }.into_any() }}
        </Section>
    }
}
