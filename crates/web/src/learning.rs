use crate::{api, connection_ui::*};
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Weights {
    outcome: i64,
    interventions: i64,
    efficiency: i64,
    quality: i64,
    #[serde(default)]
    revision: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ScoreRow {
    turn: String,
    #[serde(default)]
    prompt: String,
    #[serde(default)]
    status: String,
    total: i64,
    outcome: i64,
    interventions: i64,
    efficiency: i64,
    quality: i64,
    #[serde(default)]
    feedback: Option<i64>,
    #[serde(default)]
    breakdown: Value,
    #[serde(default)]
    created: i64,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct ProposalRow {
    id: String,
    kind: String,
    title: String,
    description: String,
    diff_preview: String,
    #[serde(default)]
    conflict: Option<String>,
    #[serde(default)]
    restore_text: Option<String>,
    #[serde(default)]
    pattern_count: i64,
    #[serde(default)]
    source: String,
    status: String,
    #[serde(default)]
    baseline_score: Option<i64>,
    #[serde(default)]
    after_score: Option<i64>,
    #[serde(default)]
    after_count: i64,
    #[serde(default)]
    delta: Option<i64>,
    #[serde(default)]
    window_days: i64,
    #[serde(default)]
    recommend_revert: bool,
    #[serde(default)]
    applied_revision: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct LearningSnapshot {
    weights: Weights,
    #[serde(default)]
    average_score: Option<i64>,
    #[serde(default)]
    scored_count: usize,
    #[serde(default)]
    min_pattern_runs: usize,
    #[serde(default)]
    last_run_at: Option<i64>,
    #[serde(default)]
    scores: Vec<ScoreRow>,
    #[serde(default)]
    proposals: Vec<ProposalRow>,
}

#[derive(Clone, Debug, Deserialize)]
struct RunResponse {
    run: Value,
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "new_skill" => "New skill",
        "update_skill" => "Skill update",
        "instruction_diff" => "Instruction diff",
        _ => "Proposal",
    }
}

fn status_label(status: &str) -> &'static str {
    match status {
        "pending" => "Pending approval",
        "approved" => "Approved",
        "rejected" => "Rejected",
        "reverted" => "Reverted",
        _ => "Unknown",
    }
}

fn score_good(score: i64) -> bool {
    score >= 80
}

pub fn panel(agent: RwSignal<String>, on_skill_applied: UiAction) -> impl IntoView {
    let remote = StoredValue::new(crate::settings::remote_id());
    let agents = scoped_agents(false, None);
    let snapshot: RwSignal<Option<LearningSnapshot>> = RwSignal::new(None);
    let loading = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let notice = RwSignal::new(String::new());

    let w_outcome = RwSignal::new("40".to_owned());
    let w_interventions = RwSignal::new("25".to_owned());
    let w_efficiency = RwSignal::new("20".to_owned());
    let w_quality = RwSignal::new("15".to_owned());
    let weights_dirty = RwSignal::new(false);

    let load = UiAction::new(move |()| {
        let aid = agent.get_untracked();
        if aid.is_empty() {
            snapshot.set(None);
            return;
        }
        loading.set(true);
        error.set(String::new());
        let path = remote.with_value(|m| {
            crate::machine_scope::api_on(m.as_deref(), &format!("/api/agents/{aid}/learning"))
        });
        spawn_local(async move {
            match api::read::<LearningSnapshot>(&path).await {
                Ok(data) => {
                    if weights_dirty.try_get_untracked() == Some(false) {
                        w_outcome.try_set(data.weights.outcome.to_string());
                        w_interventions.try_set(data.weights.interventions.to_string());
                        w_efficiency.try_set(data.weights.efficiency.to_string());
                        w_quality.try_set(data.weights.quality.to_string());
                    }
                    snapshot.try_set(Some(data));
                }
                Err(reason) => {
                    error.try_set(reason);
                }
            }
            loading.try_set(false);
        });
    });

    Effect::new(move |_| {
        let _ = agent.get();
        load.run(());
    });

    let weight_sum = Memo::new(move |_| {
        let a = w_outcome.get().trim().parse::<i64>().unwrap_or(-1);
        let b = w_interventions.get().trim().parse::<i64>().unwrap_or(-1);
        let c = w_efficiency.get().trim().parse::<i64>().unwrap_or(-1);
        let d = w_quality.get().trim().parse::<i64>().unwrap_or(-1);
        if [a, b, c, d].iter().any(|v| !(0..=100).contains(v)) {
            None
        } else {
            Some((a, b, c, d, a + b + c + d))
        }
    });

    let save_weights = UiAction::new(move |()| {
        let Some((o, i, e, q, sum)) = weight_sum.get_untracked() else {
            error.set("Weights must be integers between 0 and 100.".into());
            return;
        };
        if sum != 100 {
            error.set("Weights must sum to 100.".into());
            return;
        }
        busy.set(true);
        error.set(String::new());
        notice.set(String::new());
        let path = remote
            .with_value(|m| crate::machine_scope::api_on(m.as_deref(), "/api/learning/weights"));
        spawn_local(async move {
            let body = json!({
                "outcome": o,
                "interventions": i,
                "efficiency": e,
                "quality": q
            });
            match api::post::<Weights>(&path, &body).await {
                Ok(_) => {
                    weights_dirty.try_set(false);
                    notice.try_set("Scoring weights saved and recent runs rescored.".into());
                    load.try_run(());
                }
                Err(reason) => {
                    error.try_set(reason);
                }
            }
            busy.try_set(false);
        });
    });

    let run_now = UiAction::new(move |()| {
        let aid = agent.get_untracked();
        if aid.is_empty() {
            return;
        }
        busy.set(true);
        error.set(String::new());
        notice.set(String::new());
        let path = remote.with_value(|m| {
            crate::machine_scope::api_on(m.as_deref(), &format!("/api/agents/{aid}/learning/run"))
        });
        spawn_local(async move {
            match api::post::<RunResponse>(&path, &json!({})).await {
                Ok(resp) => {
                    let msg = resp.run["note"]
                        .as_str()
                        .unwrap_or("Learning check complete.")
                        .to_owned();
                    notice.try_set(msg);
                    load.try_run(());
                }
                Err(reason) => {
                    error.try_set(reason);
                }
            }
            busy.try_set(false);
        });
    });

    let act_on_proposal = Callback::new(move |(id, action): (String, &'static str)| {
        busy.set(true);
        error.set(String::new());
        notice.set(String::new());
        let path = remote.with_value(|m| {
            crate::machine_scope::api_on(
                m.as_deref(),
                &format!("/api/learning/proposals/{id}/{action}"),
            )
        });
        spawn_local(async move {
            match api::post::<Value>(&path, &json!({})).await {
                Ok(_) => {
                    let label = match action {
                        "approve" => "Proposal approved and applied.",
                        "reject" => "Proposal rejected.",
                        "revert" => "Applied change reverted.",
                        _ => "Updated.",
                    };
                    notice.try_set(label.into());
                    if action == "approve" || action == "revert" {
                        on_skill_applied.try_run(());
                    }
                    load.try_run(());
                }
                Err(reason) => {
                    load.try_run(());
                    error.try_set(reason);
                }
            }
            busy.try_set(false);
        });
    });

    view! {
        <div class="k-stack">
            <ErrorNotice error=error.into() retry=load label="Reload" />
            <Show when=move || !notice.with(String::is_empty)>
                <div class="k-card" role="status">
                    <Row title=notice.get() />
                </div>
            </Show>

            <Section title="Agent learning loop" actions=Box::new(move || view! {
                <Show when=move || !agents.with(Vec::is_empty)>
                    <Select name="learning-agent" small=true label="Agent" value=agent.into()
                        options=agents
                        disabled=move || busy.get()
                        change=Callback::new(move |value| agent.set(value)) />
                </Show>
                <Button label="Run learning check" variant="primary" size="sm"
                    disabled=move || busy.get() || agent.with(String::is_empty)
                    click=run_now />
            }.into_any())>
                <Show when=move || agent.with(String::is_empty) fallback=move || view! {
                    {move || match snapshot.get() {
                        None if loading.get() => view! { <Loading count=2 label="Loading learning history..." /> }.into_any(),
                        None => view! { <Empty title="No learning data yet" icon="book" /> }.into_any(),
                        Some(data) => {
                            let avg_text = data.average_score.map_or_else(
                                || "No scored runs yet".to_owned(),
                                |s| format!("Average score: {s}/100"),
                            );
                            let runs_text = format!("{} scored run(s)", data.scored_count);
                            let min_runs = data.min_pattern_runs;
                            view! {
                                <div class="k-card">
                                    <Row title=avg_text
                                        meta=Box::new(move || view! {
                                            <Badge>{runs_text.clone()}</Badge>
                                            <Badge>{format!("Min {min_runs} runs per pattern")}</Badge>
                                            <Badge>"Human approval required"</Badge>
                                        }.into_any())>
                                        <p class="k-field__hint">
                                            "Runs are scored 0–100 from deterministic signals (Outcome, Interventions, Efficiency, Quality) plus your thumbs up/down feedback. Daily and manual learning checks propose versioned skills or instruction diffs — nothing is applied until you approve it."
                                        </p>
                                    </Row>
                                </div>
                            }.into_any()
                        }
                    }}
                }>
                    <Empty title="No agents yet" icon="book" />
                </Show>
            </Section>

            <Section title="Scoring weights (sum to 100)">
                <div class="k-card">
                    <div class="k-stack learning-weights">
                        <div class="k-grid-2">
                            <Field label="Outcome (default 40)" name="weight-outcome">
                                <input class="k-input" id="weight-outcome" type="number" min="0" max="100"
                                    prop:value=w_outcome
                                    on:input=move |ev| { w_outcome.set(event_target_value(&ev)); weights_dirty.set(true); } />
                            </Field>
                            <Field label="Interventions (default 25)" name="weight-interventions">
                                <input class="k-input" id="weight-interventions" type="number" min="0" max="100"
                                    prop:value=w_interventions
                                    on:input=move |ev| { w_interventions.set(event_target_value(&ev)); weights_dirty.set(true); } />
                            </Field>
                            <Field label="Efficiency (default 20)" name="weight-efficiency">
                                <input class="k-input" id="weight-efficiency" type="number" min="0" max="100"
                                    prop:value=w_efficiency
                                    on:input=move |ev| { w_efficiency.set(event_target_value(&ev)); weights_dirty.set(true); } />
                            </Field>
                            <Field label="Quality (default 15)" name="weight-quality">
                                <input class="k-input" id="weight-quality" type="number" min="0" max="100"
                                    prop:value=w_quality
                                    on:input=move |ev| { w_quality.set(event_target_value(&ev)); weights_dirty.set(true); } />
                            </Field>
                        </div>
                        <div class="k-inline">
                            <Badge>{move || match weight_sum.get() {
                                Some((_, _, _, _, sum)) => format!("Total: {sum}/100"),
                                None => "Invalid weight".to_owned(),
                            }}</Badge>
                            <Button label="Save weights" size="sm"
                                disabled=move || busy.get() || weight_sum.get().is_none_or(|(_, _, _, _, s)| s != 100)
                                click=save_weights />
                        </div>
                    </div>
                </div>
            </Section>

            <Section title="Proposals awaiting review & applied changes">
                {move || {
                    let proposals = snapshot.get().map_or_else(Vec::new, |s| s.proposals);
                    if proposals.is_empty() {
                        return view! {
                            <Empty title="No proposals yet — click Run learning check once the agent has at least 3 runs" icon="file" />
                        }.into_any();
                    }
                    view! {
                        <div class="k-card">
                            {proposals.into_iter().map(|p| {
                                let pid_approve = p.id.clone();
                                let pid_reject = p.id.clone();
                                let pid_revert = p.id.clone();
                                let is_pending = p.status == "pending";
                                let is_approved = p.status == "approved";
                                let kind_text = kind_label(&p.kind);
                                let status_text = status_label(&p.status);
                                let evidence_badge = format!("{} run(s) evidence", p.pattern_count);
                                let comparison = if is_approved {
                                    match (p.baseline_score, p.after_score) {
                                        (Some(b), Some(a)) => {
                                            let d = p.delta.unwrap_or(a - b);
                                            let sign = if d >= 0 { "+" } else { "" };
                                            Some(format!("7d check: {b} → {a} ({sign}{d}, {} runs)", p.after_count))
                                        }
                                        (Some(b), None) => Some(format!("Baseline {b}/100 · day {}/7", p.window_days.min(7))),
                                        _ => None,
                                    }
                                } else {
                                    None
                                };
                                let blocked = p.conflict.is_some();
                                let warn_revert = p.recommend_revert && !blocked;
                                let conflict = p.conflict;
                                let title_for_code = p.title.clone();
                                let diff = p.diff_preview.clone();
                                let desc = p.description.clone();
                                let source_badge = if p.source == "agent_tool" { "Agent proposed" } else { "Learning loop" };
                                view! {
                                    <Row title=p.title
                                        meta=Box::new(move || view! {
                                            <Badge>{kind_text}</Badge>
                                            <Badge>{status_text}</Badge>
                                            <Badge>{evidence_badge.clone()}</Badge>
                                            <Badge>{source_badge}</Badge>
                                            {comparison.clone().map(|c| view! { <Badge>{c}</Badge> })}
                                            {warn_revert.then(|| view! { <span class="k-badge is-warn">"Score dropped - review this change"</span> })}
                                        }.into_any())
                                        trailing=Box::new(move || view! {
                                            <div class="k-inline">
                                                {is_pending.then(|| {
                                                    let id_a = pid_approve.clone();
                                                    let id_r = pid_reject.clone();
                                                    view! {
                                                        <Button label="Approve" variant="primary" size="sm"
                                                            disabled=move || blocked || busy.get()
                                                            click=UiAction::new(move |()| act_on_proposal.run((id_a.clone(), "approve"))) />
                                                        <Button label="Reject" size="sm"
                                                            disabled=move || busy.get()
                                                            click=UiAction::new(move |()| act_on_proposal.run((id_r.clone(), "reject"))) />
                                                    }
                                                })}
                                                {is_approved.then(|| {
                                                    let id_rev = pid_revert.clone();
                                                    view! {
                                                        <Button label="Revert" size="sm"
                                                            disabled=move || blocked || busy.get()
                                                            click=UiAction::new(move |()| act_on_proposal.run((id_rev.clone(), "revert"))) />
                                                    }
                                                })}
                                            </div>
                                        }.into_any())>
                                        <p class="k-field__hint">{desc}</p>
                                        {conflict.map(|reason| view! {
                                            <p class="k-field__hint" role="status">{reason}</p>
                                        })}
                                        {p.restore_text.filter(|text| !text.is_empty()).map(|text| view! {
                                            <Disclosure title="Instructions before approval">
                                                <p class="k-field__hint">"To restore part of the instructions, copy the lines you want into the agent’s Profile and save."</p>
                                                <Code label="Instructions before approval" text=text />
                                            </Disclosure>
                                        })}
                                        <Disclosure title="Review proposed diff">
                                            <Code label=title_for_code text=diff />
                                        </Disclosure>
                                    </Row>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
            </Section>

            <Section title="Run score history">
                {move || {
                    let scores = snapshot.get().map_or_else(Vec::new, |s| s.scores);
                    if scores.is_empty() {
                        return view! { <Empty title="No scored runs yet" icon="book" /> }.into_any();
                    }
                    view! {
                        <div class="k-card">
                            {scores.into_iter().map(|row| {
                                let title = if row.prompt.trim().is_empty() {
                                    format!("Run {}", crate::text::head(&row.turn, 8))
                                } else {
                                    row.prompt.clone()
                                };
                                let good = score_good(row.total);
                                let total_label = format!("{}/100", row.total);
                                let dims = format!(
                                    "Outcome {} · Interventions {} · Efficiency {} · Quality {}",
                                    row.outcome, row.interventions, row.efficiency, row.quality
                                );
                                let fb_badge = match row.feedback {
                                    Some(1) => Some("Thumbs up"),
                                    Some(-1) => Some("Thumbs down"),
                                    _ => None,
                                };
                                let breakdown_pretty = serde_json::to_string_pretty(&row.breakdown)
                                    .unwrap_or_else(|_| "{}".to_owned());
                                view! {
                                    <Row title=title
                                        meta=Box::new(move || view! {
                                            <Badge success=good>{total_label.clone()}</Badge>
                                            <Badge>{row.status.clone()}</Badge>
                                            {fb_badge.map(|f| view! { <Badge>{f}</Badge> })}
                                        }.into_any())>
                                        <p class="k-field__hint">{dims}</p>
                                        <Disclosure title="Inspect signal breakdown">
                                            <Code label="Score breakdown JSON".to_owned() text=breakdown_pretty />
                                        </Disclosure>
                                    </Row>
                                }
                            }).collect_view()}
                        </div>
                    }.into_any()
                }}
            </Section>
        </div>
    }
}
