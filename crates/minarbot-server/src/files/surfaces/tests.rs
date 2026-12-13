use super::*;

fn create(components: Value) -> Value {
    json!({"messages": [{"version": "1.0", "createSurface": {"surfaceId": "trip-form",
        "catalogId": CATALOG, "components": components, "dataModel": {"form": {"city": ""}}}}]})
}

fn form() -> Value {
    json!([
        {"id": "root", "component": "Column", "children": ["title", "city", "go"]},
        {"id": "title", "component": "Text", "text": "Plan a trip"},
        {"id": "city", "component": "TextField", "label": "City", "value": {"@path": "/form/city"}},
        {"id": "go", "component": "Button", "child": "go_label", "variant": "primary",
            "action": {"event": {"name": "plan", "context": {"city": {"@path": "/form/city"}}}}},
        {"id": "go_label", "component": "Text", "text": "Plan"}
    ])
}

fn refused(args: Value) -> String {
    match surface(&args) {
        Ok(_) => String::from("accepted"),
        Err(failure) => failure.message,
    }
}

#[test]
fn a_form_surface_waits_for_its_button() {
    let shown = surface(&create(form()))
        .map_err(|f| f.message)
        .unwrap_or_else(|m| panic!("{m}"));
    assert_eq!(shown.title(), "Plan a trip");
    assert_eq!(shown.events().len(), 1);
    let payload = shown.payload("reply");
    assert_eq!(payload["surface"]["surfaceId"], "trip-form");
    assert_eq!(
        payload["surface"]["components"].as_array().map(Vec::len),
        Some(5)
    );
    assert_eq!(payload["surface"]["sendDataModel"], false);
}

#[test]
fn updates_replace_components_and_upsert_data() {
    let mut args = create(form());
    let messages = args["messages"]
        .as_array_mut()
        .unwrap_or_else(|| unreachable!());
    messages.push(json!({"version": "1.0", "updateComponents": {"surfaceId": "trip-form",
        "components": [{"id": "title", "component": "Text", "text": "Where to?", "variant": "h2"}]}}));
    messages.push(
        json!({"version": "1.0", "updateDataModel": {"surfaceId": "trip-form",
        "path": "/form/days", "value": 3}}),
    );
    messages.push(
        json!({"version": "1.0", "updateDataModel": {"surfaceId": "trip-form",
        "path": "/form/city", "value": null}}),
    );
    let shown = surface(&args)
        .map_err(|f| f.message)
        .unwrap_or_else(|m| panic!("{m}"));
    assert_eq!(shown.components.len(), 5);
    assert_eq!(shown.title(), "Where to?");
    assert_eq!(shown.data, json!({"form": {"days": 3}}));
}

#[test]
fn templates_tabs_and_choices_are_accepted() {
    let components = json!([
        {"id": "root", "component": "Tabs", "tabs": [{"title": "People", "child": "people"},
            {"title": "Pick", "child": "pick"}]},
        {"id": "people", "component": "List", "children": {"componentId": "person", "path": "/people"}},
        {"id": "person", "component": "Card", "child": "name"},
        {"id": "name", "component": "Text", "text": {"@call": "formatString", "args": {"value": "${name} (${role})"}}},
        {"id": "pick", "component": "ChoicePicker", "label": "Topics", "variant": "multipleSelection",
            "displayStyle": "chips", "options": [{"label": "Sales", "value": "sales"}], "value": {"@path": "/topics"}},
    ]);
    let shown = surface(&create(components))
        .map_err(|f| f.message)
        .unwrap_or_else(|m| panic!("{m}"));
    assert!(shown.events().is_empty());
    assert_eq!(shown.title(), "Surface");
}

#[test]
fn invalid_surfaces_say_what_to_fix() {
    let mut no_root = form();
    no_root[0]["id"] = json!("main");
    assert!(refused(create(no_root)).contains("'root'"));
    let mut hyphen = form();
    hyphen[1]["id"] = json!("the-title");
    assert!(refused(create(hyphen)).contains("letters, digits and underscores"));
    let mut unknown = form();
    unknown[1]["component"] = json!("Marquee");
    assert!(refused(create(unknown)).contains("not in the basic catalog"));
    let mut extra = form();
    extra[1]["color"] = json!("red");
    assert!(refused(create(extra)).contains("check 'color'"));
    let mut password = form();
    password[2]["variant"] = json!("obscured");
    assert!(refused(create(password)).contains("request_secret"));
    let mut heading = form();
    heading[1]["variant"] = json!("h6");
    assert!(refused(create(heading)).contains("check 'variant'"));
    let mut missing = form();
    missing[3]["child"] = json!("nowhere");
    assert!(refused(create(missing)).contains("'nowhere'"));
    let mut cycle = form();
    cycle[0]["children"] = json!(["root"]);
    assert!(refused(create(cycle)).contains("contain themselves"));
    let image = json!([{"id": "root", "component": "Image", "url": "http://example.com/a.png"}]);
    assert!(refused(create(image)).contains("check 'url'"));
    let mut catalog = create(form());
    catalog["messages"][0]["createSurface"]["catalogId"] =
        json!("https://example.com/catalog.json");
    assert!(refused(catalog).contains("basic catalog"));
    let delete =
        json!({"messages": [{"version": "1.0", "deleteSurface": {"surfaceId": "trip-form"}}]});
    assert!(refused(delete).contains("Start with createSurface"));
    let mut required = form();
    required[2].as_object_mut().map(|c| c.remove("label"));
    assert!(refused(create(required)).contains("needs 'label'"));
}

#[test]
fn data_paths_follow_json_pointer() {
    let mut data = json!({"list": [1, 2]});
    let set =
        |data: &mut Value, path: &str, value: Value| put(data, path, value).map_err(|f| f.message);
    assert_eq!(set(&mut data, "/list/2", json!(3)), Ok(()));
    assert_eq!(set(&mut data, "/list/0", Value::Null), Ok(()));
    assert_eq!(set(&mut data, "/a~1b/c", json!("x")), Ok(()));
    assert_eq!(data, json!({"list": [2, 3], "a/b": {"c": "x"}}));
    assert!(set(&mut data, "/list/9", json!(1)).is_err());
    assert!(set(&mut data, "list", json!(1)).is_err());
}
