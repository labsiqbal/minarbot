//! The agent script CLI's `models`: the catalog of the provider instance the
//! agent is granted.

use super::{agent, code, id, scripts, setup};
use minarbot_testkit::{model::ScriptedModel, prelude::*};

#[tokio::test]
async fn cli_models_reads_the_granted_provider_instance_catalog() -> Result<()> {
    let model = ScriptedModel::start().await?;
    model.catalog(["fixture", "fixture-alt"]);
    let (root, cli, config) = setup(Some(&model))?;
    let app = root.start(config).await?;
    let agent = id(&agent(&app, "Owner", "fixture").await?)?;
    scripts(&app, &agent, 0, true).await?;
    let models = cli.run(&["models", &agent]).await?;
    code(&models, 0, "models")?;
    ensure!(
        models["models"] == json!(["fixture", "fixture-alt"]),
        "models: {}",
        models.json
    );
    code(
        &cli.run(&["models", &agent, "--wait"]).await?,
        2,
        "models --wait",
    )?;
    model.fail_catalog(true);
    code(&cli.run(&["models", &agent]).await?, 1, "catalog failure")?;
    model.fail_catalog(false);
    scripts(&app, &agent, 1, false).await?;
    code(&cli.run(&["models", &agent]).await?, 5, "revoked models")?;
    Ok(())
}
