#[path = "swarm_gif_hive.rs"]
mod swarm_gif_hive;

use super::swarm_api::SwarmDetailResponse;
use super::swarm_graph::{GraphOptions, PacingMode};

#[cfg(target_arch = "wasm32")]
use super::swarm_api::{format_clock_ms, format_elapsed_ms, SwarmEvent};
#[cfg(target_arch = "wasm32")]
use super::swarm_data::avatar_initial;
#[cfg(target_arch = "wasm32")]
use super::swarm_files::compact_line;
#[cfg(target_arch = "wasm32")]
use super::swarm_gif::{encode_gif89a, sample_frame_steps, RgbaFrame};
#[cfg(target_arch = "wasm32")]
use super::swarm_graph::{
    build_graph_scene, step_delay_ms, EdgeKind, GraphMode, GraphScene, NodeStepState,
};
#[cfg(target_arch = "wasm32")]
use super::swarm_hive::build_hive_scene;
#[cfg(target_arch = "wasm32")]
use swarm_gif_hive::draw_hive_to_canvas;

#[cfg(target_arch = "wasm32")]
struct CanvasTheme {
    pub bg: String,
    pub card: String,
    pub pill: String,
    pub pill_coord: String,
    pub border: String,
    pub ink: String,
    pub muted: String,
    pub brand: String,
    pub success: String,
    pub warn: String,
    pub danger: String,
    pub palette_seeds: Vec<[u8; 3]>,
}

#[cfg(target_arch = "wasm32")]
fn read_canvas_theme() -> CanvasTheme {
    use leptos::prelude::{document, window};
    let dark = document().document_element().is_none_or(|el| {
        let attr_light = el
            .get_attribute("data-theme")
            .is_some_and(|t| t.eq_ignore_ascii_case("light"));
        if attr_light {
            return false;
        }
        window()
            .get_computed_style(&el)
            .ok()
            .flatten()
            .and_then(|style| style.get_property_value("--color-bg-pane").ok())
            .is_none_or(|bg| {
                let b = bg.trim().to_ascii_lowercase();
                !b.starts_with("#fff") && b != "rgb(255, 255, 255)"
            })
    });

    if dark {
        CanvasTheme {
            bg: "#14151a".into(),
            card: "#1b1d24".into(),
            pill: "#20232c".into(),
            pill_coord: "#262847".into(),
            border: "#343846".into(),
            ink: "#f3f4f8".into(),
            muted: "#9aa0b0".into(),
            brand: "#7c83ff".into(),
            success: "#25c67a".into(),
            warn: "#f0a429".into(),
            danger: "#f25563".into(),
            palette_seeds: vec![
                [0x14, 0x15, 0x1a],
                [0x1b, 0x1d, 0x24],
                [0x20, 0x23, 0x2c],
                [0x26, 0x28, 0x47],
                [0x34, 0x38, 0x46],
                [0xf3, 0xf4, 0xf8],
                [0x9a, 0xa0, 0xb0],
                [0x7c, 0x83, 0xff],
                [0x25, 0xc6, 0x7a],
                [0xf0, 0xa4, 0x29],
                [0xf2, 0x55, 0x63],
            ],
        }
    } else {
        CanvasTheme {
            bg: "#ffffff".into(),
            card: "#f6f7fa".into(),
            pill: "#ffffff".into(),
            pill_coord: "#eceeff".into(),
            border: "#d5d8e2".into(),
            ink: "#1a1c22".into(),
            muted: "#626878".into(),
            brand: "#4f55d9".into(),
            success: "#10ab61".into(),
            warn: "#da830e".into(),
            danger: "#e72e3b".into(),
            palette_seeds: vec![
                [0xff, 0xff, 0xff],
                [0xf6, 0xf7, 0xfa],
                [0xec, 0xee, 0xff],
                [0xd5, 0xd8, 0xe2],
                [0x1a, 0x1c, 0x22],
                [0x62, 0x68, 0x78],
                [0x4f, 0x55, 0xd9],
                [0x10, 0xab, 0x61],
                [0xda, 0x83, 0x0e],
                [0xe7, 0x2e, 0x3b],
            ],
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) fn export_network_gif(
    detail: &SwarmDetailResponse,
    options: GraphOptions,
    pacing: PacingMode,
    speed: f64,
) -> Result<usize, String> {
    use leptos::prelude::document;
    use wasm_bindgen::JsCast;

    let events = detail.sorted_events();
    let steps = sample_frame_steps(events.len(), 60);
    let width: u16 = 720;
    let height: u16 = 460;
    let theme = read_canvas_theme();

    let canvas = document()
        .create_element("canvas")
        .map_err(|_| "Could not create export canvas.".to_owned())?
        .dyn_into::<web_sys::HtmlCanvasElement>()
        .map_err(|_| "Canvas element cast failed.".to_owned())?;
    canvas.set_width(u32::from(width));
    canvas.set_height(u32::from(height));

    let ctx = canvas
        .get_context("2d")
        .map_err(|_| "Could not acquire 2D canvas context.".to_owned())?
        .ok_or_else(|| "2D canvas context unavailable.".to_owned())?
        .dyn_into::<web_sys::CanvasRenderingContext2d>()
        .map_err(|_| "2D canvas context cast failed.".to_owned())?;

    let mut frames = Vec::with_capacity(steps.len());
    for &step in &steps {
        if options.mode == GraphMode::Hive {
            let hive = build_hive_scene(
                detail,
                step,
                options.hide_idle,
                options.expand_broadcasts,
            );
            draw_hive_to_canvas(
                &ctx,
                f64::from(width),
                f64::from(height),
                detail,
                &hive,
                &theme,
            );
        } else {
            let scene = build_graph_scene(detail, step, options);
            draw_scene_to_canvas(
                &ctx,
                f64::from(width),
                f64::from(height),
                detail,
                &scene,
                &theme,
            );
        }
        let rgba = read_canvas_rgba(&ctx, width, height)?;
        let delay_ms = step_delay_ms(&events, step, pacing, speed);
        let delay_cs = ((delay_ms / 10).clamp(15, 350)) as u16;
        frames.push(RgbaFrame {
            width,
            height,
            delay_cs,
            rgba,
        });
    }

    let gif_bytes = encode_gif89a(width, height, &theme.palette_seeds, &frames)?;
    let byte_len = gif_bytes.len();
    let slug = slugify(&detail.swarm.display_title());
    trigger_gif_download(&gif_bytes, &format!("{slug}-graph.gif"))?;
    Ok(byte_len)
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(dead_code)]
pub(super) fn export_network_gif(
    _detail: &SwarmDetailResponse,
    _options: GraphOptions,
    _pacing: PacingMode,
    _speed: f64,
) -> Result<usize, String> {
    Err("GIF download is only available in browser builds.".into())
}

#[cfg(target_arch = "wasm32")]
fn read_canvas_rgba(
    ctx: &web_sys::CanvasRenderingContext2d,
    width: u16,
    height: u16,
) -> Result<Vec<u8>, String> {
    use wasm_bindgen::JsValue;
    let func = js_sys::Reflect::get(ctx, &JsValue::from_str("getImageData"))
        .map_err(|_| "Canvas getImageData missing.".to_owned())?;
    let func = js_sys::Function::from(func);
    let image_data = func
        .call4(
            ctx,
            &JsValue::from_f64(0.0),
            &JsValue::from_f64(0.0),
            &JsValue::from_f64(f64::from(width)),
            &JsValue::from_f64(f64::from(height)),
        )
        .map_err(|_| "Canvas getImageData call failed.".to_owned())?;
    let data = js_sys::Reflect::get(&image_data, &JsValue::from_str("data"))
        .map_err(|_| "ImageData.data missing.".to_owned())?;
    let clamped = js_sys::Uint8ClampedArray::new(&data);
    Ok(clamped.to_vec())
}

#[cfg(target_arch = "wasm32")]
fn trigger_gif_download(bytes: &[u8], filename: &str) -> Result<(), String> {
    use leptos::prelude::document;
    use wasm_bindgen::JsCast;

    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::of1(&array.buffer());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("image/gif");
    let blob = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag)
        .map_err(|_| "Could not create GIF Blob.".to_owned())?;
    let url = web_sys::Url::create_object_url_with_blob(&blob)
        .map_err(|_| "Could not create download URL.".to_owned())?;
    let anchor = document()
        .create_element("a")
        .map_err(|_| "Could not create download anchor.".to_owned())?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "Anchor cast failed.".to_owned())?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    if let Some(body) = document().body() {
        let _ = body.append_child(&anchor);
        anchor.click();
        let _ = body.remove_child(&anchor);
    } else {
        anchor.click();
    }
    let revoke_url = url.clone();
    leptos::prelude::set_timeout(
        move || {
            let _ = web_sys::Url::revoke_object_url(&revoke_url);
        },
        std::time::Duration::from_secs(5),
    );
    Ok(())
}

#[cfg(target_arch = "wasm32")]
#[allow(clippy::too_many_arguments)]
fn draw_frame_chrome(
    ctx: &web_sys::CanvasRenderingContext2d,
    width: f64,
    height: f64,
    detail: &SwarmDetailResponse,
    step_index: usize,
    total_steps: usize,
    elapsed_ms: i64,
    current_event: Option<&SwarmEvent>,
    theme: &CanvasTheme,
) {
    ctx.set_fill_style_str(&theme.bg);
    ctx.fill_rect(0.0, 0.0, width, height);

    ctx.set_fill_style_str(&theme.card);
    ctx.fill_rect(0.0, 0.0, width, 42.0);
    ctx.set_stroke_style_str(&theme.border);
    ctx.set_line_width(1.0);
    ctx.begin_path();
    ctx.move_to(0.0, 42.0);
    ctx.line_to(width, 42.0);
    ctx.stroke();

    ctx.set_fill_style_str(&theme.ink);
    ctx.set_font("600 13px system-ui, -apple-system, sans-serif");
    let title = compact_line(&detail.swarm.display_title(), 42);
    let _ = ctx.fill_text(&title, 16.0, 26.0);

    let meta = if let Some(ev) = current_event {
        format!(
            "{step_index} of {total_steps} · #{} at {} ({})",
            ev.seq,
            format_clock_ms(ev.created_at),
            format_elapsed_ms(elapsed_ms)
        )
    } else {
        "Swarm Graph".to_owned()
    };
    ctx.set_fill_style_str(&theme.muted);
    ctx.set_font("500 11.5px ui-monospace, monospace");
    ctx.set_text_align("right");
    let _ = ctx.fill_text(&meta, width - 16.0, 26.0);
    ctx.set_text_align("left");
}

#[cfg(target_arch = "wasm32")]
fn draw_frame_footer(
    ctx: &web_sys::CanvasRenderingContext2d,
    width: f64,
    height: f64,
    detail: &SwarmDetailResponse,
    current_event: Option<&SwarmEvent>,
    theme: &CanvasTheme,
) {
    ctx.set_fill_style_str(&theme.card);
    ctx.fill_rect(0.0, height - 76.0, width, 76.0);
    ctx.set_stroke_style_str(&theme.border);
    ctx.set_line_width(1.0);
    ctx.begin_path();
    ctx.move_to(0.0, height - 76.0);
    ctx.line_to(width, height - 76.0);
    ctx.stroke();

    if let Some(ev) = current_event {
        let sender = if ev.sender.eq_ignore_ascii_case("coordinator") {
            format!("{} (coordinator)", detail.swarm.coordinator_label())
        } else {
            ev.sender.clone()
        };
        ctx.set_fill_style_str(&theme.brand);
        ctx.set_font("600 11.5px ui-monospace, monospace");
        let _ = ctx.fill_text(&format!("#{}  {}", ev.seq, sender), 16.0, height - 53.0);

        ctx.set_fill_style_str(&theme.ink);
        ctx.set_font("400 12px system-ui, -apple-system, sans-serif");
        let line = compact_line(&ev.clean_text(), 96);
        let _ = ctx.fill_text(&line, 16.0, height - 30.0);
    }
}

#[cfg(target_arch = "wasm32")]
fn draw_signal_dot(
    ctx: &web_sys::CanvasRenderingContext2d,
    x: f64,
    y: f64,
    theme: &CanvasTheme,
) {
    ctx.save();
    ctx.set_fill_style_str(&theme.brand);
    ctx.begin_path();
    let _ = ctx.arc(x, y, 5.2, 0.0, std::f64::consts::TAU);
    ctx.fill();
    ctx.set_fill_style_str(&theme.ink);
    ctx.begin_path();
    let _ = ctx.arc(x, y, 2.5, 0.0, std::f64::consts::TAU);
    ctx.fill();
    ctx.restore();
}

#[cfg(target_arch = "wasm32")]
fn draw_scene_to_canvas(
    ctx: &web_sys::CanvasRenderingContext2d,
    width: f64,
    height: f64,
    detail: &SwarmDetailResponse,
    scene: &GraphScene,
    theme: &CanvasTheme,
) {
    draw_frame_chrome(
        ctx,
        width,
        height,
        detail,
        scene.step_index,
        scene.total_steps,
        scene.elapsed_ms,
        scene.current_event.as_ref(),
        theme,
    );

    let stage_top = 48.0;
    let stage_h = 326.0;
    let scale = (width / scene.width).min(stage_h / scene.height).min(1.0);
    let off_x = (width - scene.width * scale) * 0.5;
    let off_y = stage_top + (stage_h - scene.height * scale) * 0.5;

    ctx.save();
    let _ = ctx.translate(off_x, off_y);
    let _ = ctx.scale(scale, scale);

    for edge in &scene.edges {
        let color = if edge.is_active {
            &theme.brand
        } else if edge.kind == EdgeKind::Broadcast {
            &theme.warn
        } else {
            &theme.border
        };
        ctx.save();
        ctx.set_stroke_style_str(color);
        ctx.set_line_width(edge.stroke_width);
        if edge.kind == EdgeKind::Broadcast {
            let dashes = js_sys::Array::of2(&4.0.into(), &4.0.into());
            let _ = ctx.set_line_dash(&dashes);
        }
        ctx.begin_path();
        ctx.move_to(edge.x1, edge.y1);
        ctx.quadratic_curve_to(edge.cx, edge.cy, edge.x2, edge.y2);
        ctx.stroke();

        let angle = (edge.y2 - edge.cy).atan2(edge.x2 - edge.cx);
        let len = if edge.kind == EdgeKind::Hierarchy {
            6.2 + edge.stroke_width * 0.6
        } else {
            8.0 + edge.stroke_width
        };
        ctx.set_fill_style_str(color);
        ctx.begin_path();
        ctx.move_to(edge.x2, edge.y2);
        ctx.line_to(
            edge.x2 - len * (angle - 0.42).cos(),
            edge.y2 - len * (angle - 0.42).sin(),
        );
        ctx.line_to(
            edge.x2 - len * (angle + 0.42).cos(),
            edge.y2 - len * (angle + 0.42).sin(),
        );
        ctx.close_path();
        ctx.fill();
        ctx.restore();

        let has_count_pill = edge.kind == EdgeKind::Direct && edge.count >= 2;
        if edge.is_active {
            let t = if has_count_pill { 0.68 } else { 0.5 };
            let u = 1.0 - t;
            let sx = u * u * edge.x1 + 2.0 * u * t * edge.cx + t * t * edge.x2;
            let sy = u * u * edge.y1 + 2.0 * u * t * edge.cy + t * t * edge.y2;
            draw_signal_dot(ctx, sx, sy, theme);
        }

        if has_count_pill {
            let pill_w = if edge.count >= 10 { 24.0 } else { 19.0 };
            ctx.set_fill_style_str(&theme.bg);
            ctx.set_stroke_style_str(color);
            ctx.set_line_width(1.0);
            draw_rounded_rect(
                ctx,
                edge.label_x - pill_w * 0.5,
                edge.label_y - 8.0,
                pill_w,
                16.0,
                8.0,
            );
            ctx.fill();
            ctx.stroke();
            ctx.set_fill_style_str(&theme.ink);
            ctx.set_font("600 9.5px ui-monospace, monospace");
            ctx.set_text_align("center");
            let _ = ctx.fill_text(&edge.count.to_string(), edge.label_x, edge.label_y + 3.2);
            ctx.set_text_align("left");
        }
    }

    for node in &scene.nodes {
        let rx = node.x - node.w * 0.5;
        let ry = node.y - node.h * 0.5;
        let capsule_r = node.h * 0.5;
        if node.status_post_ring {
            ctx.save();
            ctx.set_stroke_style_str(&theme.brand);
            ctx.set_line_width(1.4);
            let dashes = js_sys::Array::of2(&3.0.into(), &3.0.into());
            let _ = ctx.set_line_dash(&dashes);
            draw_rounded_rect(
                ctx,
                rx - 5.5,
                ry - 5.5,
                node.w + 11.0,
                node.h + 11.0,
                capsule_r + 5.5,
            );
            ctx.stroke();
            ctx.restore();
        }

        ctx.save();
        ctx.set_fill_style_str(if node.is_coordinator {
            &theme.pill_coord
        } else {
            &theme.pill
        });
        let stroke = if node.is_sender {
            &theme.brand
        } else if node.is_mentioned {
            &theme.ink
        } else {
            &theme.border
        };
        ctx.set_stroke_style_str(stroke);
        ctx.set_line_width(if node.is_sender || node.is_mentioned {
            1.8
        } else if node.is_coordinator {
            1.4
        } else {
            1.1
        });
        if node.is_mentioned && !node.is_sender {
            let dashes = js_sys::Array::of2(&3.5.into(), &2.5.into());
            let _ = ctx.set_line_dash(&dashes);
        } else if node.state.is_inactive_pill() && !node.is_sender {
            let dashes = js_sys::Array::of2(&4.0.into(), &3.0.into());
            let _ = ctx.set_line_dash(&dashes);
        }
        draw_rounded_rect(ctx, rx, ry, node.w, node.h, capsule_r);
        ctx.fill();
        ctx.stroke();
        ctx.restore();

        let dot_color = match node.state {
            NodeStepState::Working => &theme.brand,
            NodeStepState::Waiting => &theme.warn,
            NodeStepState::Done => &theme.success,
            NodeStepState::Failed => &theme.danger,
            NodeStepState::Stopped | NodeStepState::Idle => &theme.muted,
        };

        if node.is_coordinator {
            ctx.set_fill_style_str(&theme.card);
            ctx.set_stroke_style_str(&theme.brand);
            ctx.set_line_width(1.0);
            ctx.begin_path();
            let _ = ctx.arc(rx + 18.0, node.y, 9.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
            ctx.stroke();

            ctx.set_fill_style_str(&theme.brand);
            ctx.set_font("600 10px system-ui, -apple-system, sans-serif");
            ctx.set_text_align("center");
            let _ = ctx.fill_text(&avatar_initial(&node.label), rx + 18.0, node.y + 3.5);
            ctx.set_text_align("left");

            ctx.set_fill_style_str(&theme.ink);
            ctx.set_font("600 12px system-ui, -apple-system, sans-serif");
            let label = compact_line(&node.label, 12);
            let _ = ctx.fill_text(&label, rx + 34.0, node.y + 4.0);

            ctx.set_fill_style_str(dot_color);
            ctx.begin_path();
            let _ = ctx.arc(rx + node.w - 14.0, node.y, 3.5, 0.0, std::f64::consts::TAU);
            ctx.fill();
        } else {
            ctx.set_fill_style_str(dot_color);
            ctx.begin_path();
            let _ = ctx.arc(rx + 15.0, node.y, 3.6, 0.0, std::f64::consts::TAU);
            ctx.fill();

            ctx.set_fill_style_str(if node.state.is_inactive_pill() {
                &theme.muted
            } else {
                &theme.ink
            });
            ctx.set_font("550 11.5px system-ui, -apple-system, sans-serif");
            let max_chars = ((node.w - 36.0) / 6.8).floor().max(8.0) as usize;
            let label = compact_line(&node.label, max_chars);
            let _ = ctx.fill_text(&label, rx + 26.0, node.y + 4.0);
        }

        if node.broadcast_count > 0 {
            let badge = format!("@all {}", node.broadcast_count);
            let bc_w = if node.broadcast_count >= 10 { 48.0 } else { 44.0 };
            let bc_x = rx + node.w - bc_w + 2.0;
            let bc_y = ry - 8.5;
            ctx.set_fill_style_str(&theme.card);
            ctx.set_stroke_style_str(&theme.border);
            ctx.set_line_width(1.0);
            draw_rounded_rect(ctx, bc_x, bc_y, bc_w, 15.0, 7.5);
            ctx.fill();
            ctx.stroke();
            ctx.set_fill_style_str(&theme.muted);
            ctx.set_font("600 9px ui-monospace, monospace");
            ctx.set_text_align("center");
            let _ = ctx.fill_text(&badge, bc_x + bc_w * 0.5, bc_y + 10.5);
            ctx.set_text_align("left");
        }
    }
    ctx.restore();

    draw_frame_footer(
        ctx,
        width,
        height,
        detail,
        scene.current_event.as_ref(),
        theme,
    );
}

#[cfg(target_arch = "wasm32")]
fn draw_rounded_rect(
    ctx: &web_sys::CanvasRenderingContext2d,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    r: f64,
) {
    let r = r.min(w * 0.5).min(h * 0.5);
    ctx.begin_path();
    ctx.move_to(x + r, y);
    ctx.line_to(x + w - r, y);
    ctx.quadratic_curve_to(x + w, y, x + w, y + r);
    ctx.line_to(x + w, y + h - r);
    ctx.quadratic_curve_to(x + w, y + h, x + w - r, y + h);
    ctx.line_to(x + r, y + h);
    ctx.quadratic_curve_to(x, y + h, x, y + h - r);
    ctx.line_to(x, y + r);
    ctx.quadratic_curve_to(x, y, x + r, y);
    ctx.close_path();
}

#[cfg(target_arch = "wasm32")]
fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
        if out.len() >= 36 {
            break;
        }
    }
    let trimmed = out.trim_matches('-');
    if trimmed.is_empty() {
        "swarm".into()
    } else {
        trimmed.to_owned()
    }
}
