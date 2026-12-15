//! System Monitor layout smoke: a long prerequisite fix command and a long
//! failed-turn message wrap cleanly inside the Monitor panel without expanding
//! the System Health section, clipping chips, or pushing the alert count off
//! screen.

use super::*;
use minarbot_testkit::providers::AgentSpec;

const LONG_CHROME_FIX: &str = concat!(
    "sudo sh -c 'set -eu; d=$(mktemp -d /tmp/minarbot-chrome.XXXXXX); ",
    "trap \"rm -r -- \\\"$d\\\"\" EXIT; ",
    "curl -fsSL --proto =https --proto-redir =https --connect-timeout 15 --max-time 180 ",
    "-o \"$d/google-chrome-stable.deb\" ",
    "https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb; ",
    "printf \"!<arch>\\n\" | cmp -s -n 8 - \"$d/google-chrome-stable.deb\" ",
    "|| { echo \"Downloaded file is not a valid Debian package.\" >&2; exit 1; }; ",
    "chmod 0755 \"$d\"; chmod 0644 \"$d/google-chrome-stable.deb\"; ",
    "DEBIAN_FRONTEND=noninteractive apt-get update; ",
    "DEBIAN_FRONTEND=noninteractive apt-get install -y -- \"$d/google-chrome-stable.deb\"'"
);

const LONG_FAILED_TURN_ERROR: &str = "Failed calling https://very-long-unbroken-deployment-host.example/api/v1/releases/1234567890abcdef: timeout";

const LAYOUT_CHECK_JS: &str = r#"(() => {
    const panel = document.querySelector('.right-panel__body.vulp-mon');
    const health = document.querySelector('section[aria-label="System health"]');
    if (!panel || !health) return { ready: false };
    const top = health.querySelector('.swarm-ov-goal__top');
    const alertLabel = top?.querySelector('.swarm-ov-goal__parallel');
    const leds = health.querySelector('.vulp-mon-leds');
    const chips = [...health.querySelectorAll('.vulp-mon-led-link')];
    const cmd = health.querySelector('.vulp-mon-err-row__cmd');
    const errMsg = health.querySelector('a.vulp-mon-err-row .vulp-mon-err-row__msg');
    if (!top || !alertLabel || !leds || !cmd || !errMsg) return { ready: false };
    const pRect = panel.getBoundingClientRect();
    const hRect = health.getBoundingClientRect();
    const aRect = alertLabel.getBoundingClientRect();
    const cRect = cmd.getBoundingClientRect();
    const mRect = errMsg.getBoundingClientRect();
    const cmdStyle = getComputedStyle(cmd);
    const clippedChips = chips
        .map(el => ({ text: el.textContent?.trim(), right: el.getBoundingClientRect().right }))
        .filter(c => c.right > hRect.right + 1);
    const overflowing = [...health.querySelectorAll('.swarm-ov-goal__top, .vulp-mon-leds, .vulp-mon-errors, .vulp-mon-err-row, .vulp-mon-err-row__cmd, .vulp-mon-err-row__msg')]
        .filter(el => el.scrollWidth > Math.max(el.clientWidth, 0) + 1 || el.getBoundingClientRect().right > hRect.right + 1)
        .map(el => `${el.className} ${el.scrollWidth}/${el.clientWidth} right=${Math.round(el.getBoundingClientRect().right)}>${Math.round(hRect.right)}`);
    return {
        ready: true,
        panelScroll: panel.scrollWidth,
        panelClient: panel.clientWidth,
        healthScroll: health.scrollWidth,
        healthClient: health.clientWidth,
        healthRight: Math.round(hRect.right),
        panelRight: Math.round(pRect.right),
        alertText: alertLabel.textContent?.trim(),
        alertVisible: aRect.left >= hRect.left - 1 && aRect.right <= hRect.right + 1 && aRect.width > 0,
        cmdText: cmd.textContent,
        cmdFont: cmdStyle.fontFamily,
        cmdUserSelect: cmdStyle.userSelect,
        cmdRight: Math.round(cRect.right),
        errText: errMsg.textContent,
        errRight: Math.round(mRect.right),
        clippedChips,
        overflowing,
    };
})()"#;

async fn assert_health_fits(page: &Browser, step: &str) -> Result<()> {
    let report = until_value(
        step,
        || async { page.evaluate(LAYOUT_CHECK_JS).await },
        |v| v["ready"] == true,
    )
    .await?;
    ensure!(
        report["panelScroll"].as_f64().unwrap_or(9999.0)
            <= report["panelClient"].as_f64().unwrap_or(0.0) + 1.0,
        "{step}: monitor panel overflows horizontally: {report}"
    );
    ensure!(
        report["healthScroll"].as_f64().unwrap_or(9999.0)
            <= report["healthClient"].as_f64().unwrap_or(0.0) + 1.0,
        "{step}: system health section overflows horizontally: {report}"
    );
    ensure!(
        report["healthRight"].as_i64().unwrap_or(9999)
            <= report["panelRight"].as_i64().unwrap_or(0) + 1,
        "{step}: system health extends past monitor panel edge: {report}"
    );
    ensure!(
        report["alertVisible"] == true,
        "{step}: alert count is clipped or off-screen: {report}"
    );
    ensure!(
        report["clippedChips"] == json!([]),
        "{step}: health chips did not wrap inside the section: {report}"
    );
    ensure!(
        report["overflowing"] == json!([]),
        "{step}: health child elements overflow: {report}"
    );
    ensure!(
        report["cmdText"] == LONG_CHROME_FIX,
        "{step}: fix command was truncated or altered: {}",
        report["cmdText"]
    );
    ensure!(
        report["cmdUserSelect"] != "none",
        "{step}: fix command is not selectable: {report}"
    );
    ensure!(
        report["cmdFont"]
            .as_str()
            .is_some_and(|f| f.to_ascii_lowercase().contains("mono")),
        "{step}: fix command is not rendered in a monospace font: {report}"
    );
    ensure!(
        report["errText"]
            .as_str()
            .is_some_and(|t| t.contains("very-long-unbroken-deployment-host.example")),
        "{step}: failed-turn row missing error text: {report}"
    );
    Ok(())
}

#[tokio::test]
async fn monitor_system_health_wraps_long_fix_commands_and_errors_without_overflow() -> Result<()> {
    let root = TestRoot::new()?;
    let model = catalog_model().await?;
    let mut app = start(&root).await?;
    seed_instance(&app, &root, &model).await?;
    let worker = AgentSpec::new("Deployer")
        .field("model", MODELS[0])
        .instance("smoke-codex")
        .create(&app)
        .await?;
    let worker_id = worker["id"].as_str().ok_or("worker id")?.to_owned();
    app.edit_database(|db| {
        db.execute(
            "INSERT INTO turns(id,agent,text,reply,status,error,created,paused) \
             VALUES (?,?, 'Deploy build', '', 'failed', ?, '2026-12-16T04:00:00.000Z', 0)",
            (new_id(), &worker_id, LONG_FAILED_TURN_ERROR),
        )?;
        Ok(())
    })
    .await?;

    let agents = app.get("/api/agents").await?;
    let guide_id = agents["guide"]["id"].as_str().ok_or("guide id")?.to_owned();
    let guide_name = agents["guide"]["name"]
        .as_str()
        .unwrap_or("Vulp")
        .to_owned();

    browser::smoke("monitor-system-health", async |page: &Browser| {
        page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": 1440,
                "height": 900,
                "deviceScaleFactor": 1,
                "mobile": false,
            }),
        )
        .await?;
        page.goto(&app.url(&format!("/agents/{guide_id}"))).await?;
        page.find("textbox", &format!("Message {guide_name}"))
            .await?;

        // Patch /api/vulp/monitor responses in the page so the missing-browser
        // prerequisite carries the full Ubuntu Chrome fix command even on hosts
        // that already have Chrome installed.
        let patch_js = format!(
            r#"(() => {{
                const origFetch = window.fetch.bind(window);
                const fixCmd = {fix_cmd};
                window.fetch = async (input, init) => {{
                    const res = await origFetch(input, init);
                    const url = String(input?.url ?? input);
                    if (!url.includes('/api/vulp/monitor')) return res;
                    const body = await res.clone().json();
                    const prereqs = (body.health?.prerequisites ?? []).map(p =>
                        p.id === 'browser'
                            ? {{ ...p, status: 'error', detail: 'Not installed', fix: fixCmd, fixCommand: fixCmd }}
                            : p
                    );
                    if (!prereqs.some(p => p.id === 'browser')) {{
                        prereqs.unshift({{ id: 'browser', name: 'Browser', status: 'error', detail: 'Not installed', fix: fixCmd, fixCommand: fixCmd, href: null }});
                    }}
                    const alerts = Math.max(body.health?.alertCount ?? 0, 2);
                    body.health = {{ ...body.health, prerequisites: prereqs, alertCount: alerts }};
                    body.kpi = {{ ...body.kpi, alerts }};
                    return new Response(JSON.stringify(body), {{
                        status: res.status,
                        statusText: res.statusText,
                        headers: {{ 'content-type': 'application/json' }},
                    }});
                }};
                return true;
            }})()"#,
            fix_cmd = json!(LONG_CHROME_FIX),
        );
        page.evaluate(&patch_js).await?;

        if !page.query("button", Some("Show details"), None).await?.is_empty() {
            page.click("button", "Show details").await?;
        }
        page.click("button", "Refresh").await?;
        assert_health_fits(page, "monitor panel at 1440px desktop").await?;

        // Narrow phone sheet must also keep System Health strictly within bounds.
        page.phone(390, 844).await?;
        if !page.query("button", Some("Show details"), None).await?.is_empty() {
            page.click("button", "Show details").await?;
        }
        assert_health_fits(page, "monitor sheet at 390px phone").await?;
        Ok(())
    })
    .await
}
