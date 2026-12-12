//! Settings opens as one floating dialog and keeps its navigation mounted.
use super::*;

pub(super) async fn check_sections(page: &Browser) -> Result<()> {
    let nav = page.find("navigation", "Settings").await?;
    let floating = page
        .evaluate(
            "(() => {
        const dialog = document.querySelector('#appearance-dialog:modal');
        if (!dialog) return false;
        const box = dialog.getBoundingClientRect();
        return box.x >= 20 && box.y >= 20 &&
            Math.abs(box.left + box.right - innerWidth) < 2 &&
            Math.abs(box.top + box.bottom - innerHeight) < 2;
    })()",
        )
        .await?;
    ensure!(
        floating == true,
        "desktop Settings did not float over the workspace"
    );
    let sections = page.query("button", None, Some(nav)).await?;
    ensure!(sections.len() >= 10, "settings sections: {sections:?}");
    for (_, section) in &sections {
        let button = page.find_in("button", section, Some(nav)).await?;
        page.click_element(button).await?;
        page.find("heading", section).await?;
        page.expect_clean(section)?;
        same_document(page, section).await?;
    }
    Ok(())
}
