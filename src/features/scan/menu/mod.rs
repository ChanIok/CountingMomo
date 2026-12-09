pub mod constants;
pub mod vision;

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use crate::core::{Error, error, error_with, text_key, with_detail};
use crate::features::scan::capture::{self, Frame};
use crate::features::scan::menu::constants::{
    CHILD_HALF_SIZE, CHILD_ROW_STEP, LAYOUT_ANCHOR_TOLERANCE, MENU_RECT, OUTER_SCROLL_POINT,
    ROOT_HALF_SIZE, ROOT_LAYOUT_MIN_Y, ROOT_ROW_COUNT,
};
use crate::features::scan::menu::vision::{
    bounds, gray_float, icon_signal, infer_root_layout, locate, notches_for, root_row_of, selected,
    target_point,
};
use crate::features::scan::runtime::{self, ScanInterrupt};
use crate::features::scan::state::WorkerContext;
use crate::features::window;
use crate::utils::{image, timer};
use crate::vision::{BgrImage, FloatImage, Point};

#[derive(Debug, Clone, Copy)]
pub struct IconDefinition {
    pub id: &'static str,
    pub size: i32,
    pub png: &'static [u8],
}

macro_rules! icon_def {
    ($id:literal, $size:expr) => {
        IconDefinition {
            id: $id,
            size: $size,
            png: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/resources/categories/",
                $id,
                ".png"
            )),
        }
    };
}

#[derive(Debug, Clone, Copy)]
pub struct GroupDefinition {
    pub id: &'static str,
    pub expanded_parent_y: i32,
    pub viewport_bottom_offset: i32,
    pub bottom_fade_inset: i32,
    pub entry: Option<IconDefinition>,
    pub categories: &'static [IconDefinition],
}

#[derive(Debug, Clone)]
pub struct Icon {
    pub definition: &'static IconDefinition,
    pub signal: FloatImage,
}

#[derive(Debug, Clone)]
pub struct Group {
    pub definition: &'static GroupDefinition,
    pub entry: Option<Icon>,
    pub categories: Vec<Icon>,
}

#[derive(Debug, Default)]
pub struct Catalog {
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, Copy)]
pub struct Match {
    pub point: Point,
}

#[derive(Debug, Clone, Copy)]
pub struct RootLayout {
    pub origin: i32,
    pub expanded: bool,
    pub highlighted: i32,
    pub points: [Point; ROOT_ROW_COUNT],
}

#[derive(Default)]
pub struct MenuState {
    pub catalog: Arc<Catalog>,
    pub frame_timeout: f64,
    pub pixels_per_notch: f64,
    pub last_frame: Option<Frame>,
    pub stage: String,
}

const PARK_POINT: [i32; 2] = [193, 60];

const CALIBRATION_NOTCHES: i32 = 2;
const CALIBRATION_MIN_MATCHES: usize = 2;
const CALIBRATION_SHIFT_TOLERANCE: i32 = 2;
const MIN_WHEEL_RATE: f64 = 4.0;
const MAX_WHEEL_RATE: f64 = 128.0;
const ROOT_SEEK_NOTCHES: i32 = 6;
const CHILD_SEEK_NOTCHES: i32 = 6;
const REVEAL_MAX_NOTCHES: i32 = 24;

const ALIGN_NOTCHES: i32 = 8;
const ALIGN_MAX_ATTEMPTS: i32 = 4;
const ALIGN_TOLERANCE: i32 = 2;

const MAX_MENU_SCROLLS: i32 = 30;

const RESET_NOTCHES: i32 = 40;
const RESET_MAX_ATTEMPTS: i32 = 5;

const OUTER_TOP_ORIGIN: i32 = 144;
const OUTER_TOP_TOLERANCE: i32 = 8;

const WHEEL_STEP_INTERVAL: f64 = 0.017;
const HOVER_SECONDS: f64 = 0.15;
const PARK_DELAY_SECONDS: f64 = 0.12;
const INPUT_CHECK_INTERVAL: Duration = Duration::from_millis(10);

const CHILD_TARGET_TOP_OFFSET: i32 = 53;

static CLOTHING_CATEGORIES: [IconDefinition; 7] = [
    icon_def!("hair", 37),
    icon_def!("dresses", 37),
    icon_def!("outerwear", 37),
    icon_def!("tops", 37),
    icon_def!("bottoms", 37),
    icon_def!("socks", 37),
    icon_def!("shoes", 37),
];

static ACCESSORIES_CATEGORIES: [IconDefinition; 16] = [
    icon_def!("hair_accessories", 29),
    icon_def!("headwear", 29),
    icon_def!("earrings", 29),
    icon_def!("neckwear", 29),
    icon_def!("bracelets", 29),
    icon_def!("chokers", 29),
    icon_def!("gloves", 32),
    icon_def!("face_decorations", 29),
    icon_def!("chest_accessories", 29),
    icon_def!("pendants", 29),
    icon_def!("backpieces", 29),
    icon_def!("rings", 29),
    icon_def!("arm_decorations", 29),
    icon_def!("handhelds", 29),
    icon_def!("body_paint", 29),
    icon_def!("shapeshifting_accessories", 32),
];

static MAKEUP_CATEGORIES: [IconDefinition; 5] = [
    icon_def!("base_makeup", 29),
    icon_def!("eyebrows", 29),
    icon_def!("eyelashes", 29),
    icon_def!("contact_lenses", 29),
    icon_def!("lips", 29),
];

static GROUPS: [GroupDefinition; 3] = [
    GroupDefinition {
        id: "clothing",
        expanded_parent_y: 0,
        viewport_bottom_offset: 0,
        bottom_fade_inset: 0,
        entry: None,
        categories: &CLOTHING_CATEGORIES,
    },
    GroupDefinition {
        id: "accessories",
        expanded_parent_y: 148,
        viewport_bottom_offset: 0,
        bottom_fade_inset: 0,
        entry: Some(icon_def!("accessories", 37)),
        categories: &ACCESSORIES_CATEGORIES,
    },
    GroupDefinition {
        id: "makeup",
        expanded_parent_y: 204,
        viewport_bottom_offset: 279,
        bottom_fade_inset: 45,
        entry: Some(icon_def!("makeup", 37)),
        categories: &MAKEUP_CATEGORIES,
    },
];

fn pause(ctx: &WorkerContext, duration: f64) -> Result<(), Error> {
    let deadline = Instant::now() + Duration::from_secs_f64(duration);
    loop {
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        window::check(&ctx.control, &ctx.session.resources.target, true)?;
        let slice = deadline.min(now + INPUT_CHECK_INTERVAL);
        timer::sleep_until(slice)?;
    }
}

fn park(ctx: &WorkerContext) -> Result<(), Error> {
    window::position_pointer(
        &ctx.control,
        &ctx.session.resources.target,
        POINT {
            x: PARK_POINT[0],
            y: PARK_POINT[1],
        },
    )
}

fn send_input(ctx: &WorkerContext, point: Point, notches: i32) -> Result<i64, Error> {
    window::position_pointer(
        &ctx.control,
        &ctx.session.resources.target,
        POINT {
            x: point.x,
            y: point.y,
        },
    )?;
    pause(ctx, HOVER_SECONDS)?;
    if notches != 0 {
        window::wheel(&ctx.control, &ctx.session.resources.target, notches)?;
    } else {
        window::click(&ctx.control, &ctx.session.resources.target)?;
    }
    pause(ctx, PARK_DELAY_SECONDS)?;
    park(ctx)?;
    Ok(capture::source_time())
}

fn send_wheel_steps(ctx: &WorkerContext, point: Point, notches: i32) -> Result<i64, Error> {
    if notches == 0 || !(-window::MAX_WHEEL_NOTCHES..=window::MAX_WHEEL_NOTCHES).contains(&notches)
    {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_wheel_amount",
        ));
    }
    window::position_pointer(
        &ctx.control,
        &ctx.session.resources.target,
        POINT {
            x: point.x,
            y: point.y,
        },
    )?;
    pause(ctx, HOVER_SECONDS)?;

    let step = if notches > 0 { 1 } else { -1 };
    let count = notches.abs();
    for i in 0..count {
        window::wheel(&ctx.control, &ctx.session.resources.target, step)?;
        if WHEEL_STEP_INTERVAL > 0.0 && i + 1 < count {
            pause(ctx, WHEEL_STEP_INTERVAL)?;
        }
    }

    pause(ctx, PARK_DELAY_SECONDS)?;
    park(ctx)?;
    Ok(capture::source_time())
}

fn send_scroll(ctx: &WorkerContext, point: Point, notches: i32) -> Result<i64, Error> {
    if notches == 0 {
        return Err(with_detail(
            error("error.unexpected"),
            "invalid_wheel_amount",
        ));
    }
    if notches < 0 {
        send_wheel_steps(ctx, point, notches)
    } else {
        send_input(ctx, point, notches)
    }
}

fn navigation_error(reason: &str) -> Error {
    with_detail(error("error.scan.interrupted"), reason)
}

fn wait_navigation<P>(
    ctx: &mut WorkerContext,
    mut after_source_time: i64,
    predicate: Option<P>,
    timeout_reason: &str,
) -> Result<Frame, Error>
where
    P: Fn(&BgrImage) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs_f64(ctx.session.menu.frame_timeout);
    let mut require_change = false;
    let target = ctx.session.resources.target;

    while Instant::now() < deadline {
        let ctrl = &ctx.control;
        let frame = match capture::wait_stable_frame(
            &mut ctx.capture,
            after_source_time,
            deadline,
            || window::check(ctrl, &target, true),
            require_change,
        ) {
            Ok(frame) => frame,
            Err(mut err) => {
                if !ctx.session.menu.stage.is_empty() {
                    if err.detail.is_empty() {
                        err.detail = ctx.session.menu.stage.clone();
                    } else {
                        err.detail = format!("{} ({})", err.detail, ctx.session.menu.stage);
                    }
                }
                return Err(err);
            }
        };

        let Some(frame) = frame else {
            return Err(with_detail(
                error("error.scan.interrupted"),
                format!("{timeout_reason} ({})", ctx.session.menu.stage),
            ));
        };

        ctx.session.menu.last_frame = Some(frame.clone());
        if let Some(ref pred) = predicate
            && !pred(&frame.bgr)
        {
            after_source_time = frame.source_time;
            require_change = true;
            continue;
        }
        return Ok(frame);
    }

    Err(with_detail(
        error("error.scan.interrupted"),
        format!("{timeout_reason} ({})", ctx.session.menu.stage),
    ))
}

fn wait_navigation_any(ctx: &mut WorkerContext, after_source_time: i64) -> Result<Frame, Error> {
    wait_navigation::<fn(&BgrImage) -> bool>(ctx, after_source_time, None, "navigation_timeout")
}

fn calibrate_wheel(ctx: &mut WorkerContext, point: Point) -> Result<f64, Error> {
    let catalog = ctx.session.menu.catalog.clone();

    let positions_of =
        |img: &BgrImage, reference: &[(&'static str, i32)]| -> Vec<(&'static str, i32)> {
            let mut out = Vec::new();
            for &(id, _) in reference {
                if let Some(icon) = vision::find_icon(&catalog, id)
                    && let Some(matched) = locate(img, icon, &MENU_RECT, false)
                {
                    out.push((id, matched.point.y));
                }
            }
            out
        };

    let median_shift = |from: &[(&'static str, i32)], to: &[(&'static str, i32)]| -> i32 {
        let mut shifts = Vec::new();
        for &(id, y_from) in from {
            if let Some(&(_, y_to)) = to.iter().find(|&&(other_id, _)| other_id == id) {
                shifts.push(y_from - y_to);
            }
        }
        if shifts.is_empty() {
            return 0;
        }
        shifts.sort_unstable();
        let median = shifts[shifts.len() / 2];
        let consistent = shifts
            .iter()
            .filter(|&&v| (v - median).abs() <= CALIBRATION_SHIFT_TOLERANCE)
            .count();
        if consistent >= CALIBRATION_MIN_MATCHES {
            median
        } else {
            0
        }
    };

    ctx.session.menu.stage = "calibrating".to_string();
    let mut before: Vec<(&'static str, i32)> = Vec::new();
    {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        for group in &catalog.groups {
            if let Some(entry) = &group.entry
                && let Some(matched) = locate(img, entry, &MENU_RECT, false)
            {
                before.push((entry.definition.id, matched.point.y));
            }
            for icon in &group.categories {
                if let Some(matched) = locate(img, icon, &MENU_RECT, false) {
                    before.push((icon.definition.id, matched.point.y));
                }
            }
        }
    }

    if before.len() < CALIBRATION_MIN_MATCHES {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "navigation_calibration_failed: not enough matches",
        ));
    }

    let down = send_scroll(ctx, point, CALIBRATION_NOTCHES)?;
    wait_navigation_any(ctx, down)?;

    let after_down = positions_of(&ctx.session.menu.last_frame.as_ref().unwrap().bgr, &before);
    let down_shift = median_shift(&before, &after_down);

    let up = send_scroll(ctx, point, -CALIBRATION_NOTCHES)?;
    let catalog_for_pred = catalog.clone();
    let before_for_pred = before.clone();
    wait_navigation(
        ctx,
        up,
        Some(move |img: &BgrImage| {
            let mut matched = 0usize;
            for &(id, y) in &before_for_pred {
                if let Some(icon) = vision::find_icon(&catalog_for_pred, id)
                    && let Some(m) = locate(img, icon, &MENU_RECT, false)
                    && (m.point.y - y).abs() <= CALIBRATION_SHIFT_TOLERANCE
                {
                    matched += 1;
                }
            }
            matched >= CALIBRATION_MIN_MATCHES
        }),
        "navigation_calibration_failed",
    )?;

    let after_up = positions_of(
        &ctx.session.menu.last_frame.as_ref().unwrap().bgr,
        &after_down,
    );
    let up_shift = -median_shift(&after_down, &after_up);
    let rate = down_shift as f64 / CALIBRATION_NOTCHES as f64;
    if down_shift <= 0
        || (down_shift - up_shift).abs() > CALIBRATION_SHIFT_TOLERANCE
        || !(MIN_WHEEL_RATE..=MAX_WHEEL_RATE).contains(&rate)
    {
        return Err(with_detail(
            error("error.scan.interrupted"),
            format!(
                "navigation_calibration_failed: down={down_shift} up={up_shift} rate={rate:.2}"
            ),
        ));
    }
    Ok(rate)
}

fn ensure_wheel_rate(ctx: &mut WorkerContext, point: Point) -> Result<bool, Error> {
    if ctx.session.menu.pixels_per_notch > 0.0 {
        return Ok(false);
    }
    let rate = calibrate_wheel(ctx, point)?;
    ctx.session.menu.pixels_per_notch = rate;
    Ok(true)
}

fn align_parent(ctx: &mut WorkerContext, group: &Group) -> Result<(), Error> {
    let Some(entry) = &group.entry else {
        return Ok(());
    };
    let lost = || {
        with_detail(
            error("error.scan.interrupted"),
            format!("navigation_parent_lost: {}", group.definition.id),
        )
    };
    let row = root_row_of(entry.definition.id).ok_or_else(lost)?;
    let point = Point::new(OUTER_SCROLL_POINT[0], OUTER_SCROLL_POINT[1]);

    for _ in 0..ALIGN_MAX_ATTEMPTS {
        let layout = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
        }
        .ok_or_else(lost)?;

        if layout.points[row].y <= group.definition.expanded_parent_y + ALIGN_TOLERANCE {
            return Ok(());
        }

        let sent = send_scroll(ctx, point, ALIGN_NOTCHES)?;
        wait_navigation_any(ctx, sent)?;
    }

    Err(with_detail(
        error("error.scan.interrupted"),
        format!("navigation_child_bounds_unknown: {}", group.definition.id),
    ))
}

fn rewind_outer(ctx: &mut WorkerContext) -> Result<(), Error> {
    let point = Point::new(OUTER_SCROLL_POINT[0], OUTER_SCROLL_POINT[1]);
    for _ in 0..RESET_MAX_ATTEMPTS {
        let before = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
        };
        let sent = send_scroll(ctx, point, -RESET_NOTCHES)?;
        wait_navigation_any(ctx, sent)?;
        let after = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
        }
        .ok_or_else(|| navigation_error("rewind_outer: layout missing"))?;

        if (after.origin - OUTER_TOP_ORIGIN).abs() <= OUTER_TOP_TOLERANCE {
            return Ok(());
        }
        if let Some(prev) = before
            && (after.origin - prev.origin).abs() <= LAYOUT_ANCHOR_TOLERANCE
        {
            return Ok(());
        }
    }
    Err(navigation_error("rewind_outer: max attempts"))
}

fn click_root_row(ctx: &mut WorkerContext, row: usize) -> Result<(), Error> {
    let layout = {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
    };
    let Some(layout) = layout else {
        return Err(navigation_error("click_root_row: layout missing"));
    };
    if row >= layout.points.len() {
        return Err(navigation_error("click_root_row: row out of range"));
    }
    let point = layout.points[row];
    if point.y - ROOT_HALF_SIZE < MENU_RECT[1] || point.y + ROOT_HALF_SIZE >= MENU_RECT[3] {
        return Err(navigation_error("click_root_row: point outside menu"));
    }
    let sent = send_input(ctx, point, 0)?;
    wait_navigation_any(ctx, sent)?;
    Ok(())
}

fn seek(
    ctx: &mut WorkerContext,
    group: &Group,
    icon: &Icon,
    direction: i32,
    root: bool,
) -> Result<Match, Error> {
    let child = group.entry.is_some() && !root;
    ctx.session.menu.stage = format!("seeking {}/{}", group.definition.id, icon.definition.id);

    let mut retried_bounds = false;
    let mut count = 0;
    while count <= MAX_MENU_SCROLLS {
        window::check(&ctx.control, &ctx.session.resources.target, true)?;

        let (layout, area, direct_match, expected) = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            let flat = gray_float(img);
            let layout =
                infer_root_layout(&ctx.session.menu.catalog, img, &flat).ok_or_else(|| {
                    with_detail(
                        error("error.scan.interrupted"),
                        format!("navigation_bounds_unknown: {}", group.definition.id),
                    )
                })?;
            let area = if child {
                bounds(group, &layout)
            } else {
                Some(MENU_RECT)
            };
            let direct = area.and_then(|a| locate(img, icon, &a, child));
            let expected = if direct.is_none() && area.is_some() {
                target_point(group, icon, img, &layout, root)
            } else {
                None
            };
            (layout, area, direct, expected)
        };
        let _ = layout;

        let Some(area) = area else {
            if child && !retried_bounds {
                retried_bounds = true;
                align_parent(ctx, group)?;
                continue;
            }
            return Err(with_detail(
                error("error.scan.interrupted"),
                format!("navigation_bounds_unknown: {}", group.definition.id),
            ));
        };

        if let Some(matched) = direct_match {
            return Ok(matched);
        }

        if let Some(exp) = expected {
            let top = if child { area[1] } else { MENU_RECT[1] };
            let bottom = if child { area[3] } else { MENU_RECT[3] };
            let half = if child {
                CHILD_HALF_SIZE
            } else {
                ROOT_HALF_SIZE
            };
            if exp.y - half >= top && exp.y + half < bottom {
                return Ok(Match { point: exp });
            }
        }

        if count == MAX_MENU_SCROLLS {
            break;
        }

        let scroll_direction = if let Some(exp) = expected {
            let ideal = if child {
                area[1] + CHILD_TARGET_TOP_OFFSET
            } else {
                (MENU_RECT[1] + MENU_RECT[3]) / 2
            };
            if exp.y > ideal { 1 } else { -1 }
        } else {
            direction
        };

        let mut point = Point::new(OUTER_SCROLL_POINT[0], OUTER_SCROLL_POINT[1]);
        let mut notches = ROOT_SEEK_NOTCHES;
        if child {
            point = Point::new(OUTER_SCROLL_POINT[0], (area[1] + area[3]) / 2);
            if ensure_wheel_rate(ctx, point)? {
                continue;
            }
            let rate = ctx.session.menu.pixels_per_notch;
            let limit = (((area[3] - area[1] - CHILD_ROW_STEP) as f64) / rate).floor() as i32;
            let limit = limit.max(1);
            let distance = if let Some(exp) = expected {
                (exp.y - (area[1] + CHILD_TARGET_TOP_OFFSET)).abs()
            } else {
                (CHILD_SEEK_NOTCHES as f64 * rate) as i32
            };
            notches = notches_for(distance, rate, limit);
        }

        let sent = send_scroll(ctx, point, scroll_direction * notches)?;
        count += 1;
        wait_navigation_any(ctx, sent)?;
    }

    Err(with_detail(
        error("error.scan.interrupted"),
        format!("navigation_seek_limit: {}", icon.definition.id),
    ))
}

fn load_catalog() -> Result<Catalog, Error> {
    let make_icon = |definition: &'static IconDefinition| -> Result<Icon, Error> {
        let pixels = image::load_memory(definition.png, &format!("{}.png", definition.id))?;
        if pixels.width() as i32 != definition.size || pixels.height() as i32 != definition.size {
            return Err(with_detail(
                error("error.app.corrupted"),
                format!("invalid_icon_geometry: {}", definition.id),
            ));
        }
        let signal = icon_signal(&pixels);
        if signal.l2_norm() == 0.0 {
            return Err(with_detail(
                error("error.app.corrupted"),
                format!("empty_icon: {}", definition.id),
            ));
        }
        Ok(Icon { definition, signal })
    };

    let mut groups = Vec::with_capacity(GROUPS.len());
    for definition in &GROUPS {
        let entry = match &definition.entry {
            Some(entry_def) => Some(make_icon(entry_def)?),
            None => None,
        };
        let mut categories = Vec::with_capacity(definition.categories.len());
        for category in definition.categories {
            categories.push(make_icon(category)?);
        }
        groups.push(Group {
            definition,
            entry,
            categories,
        });
    }
    Ok(Catalog { groups })
}

pub fn prepare(ctx: &mut WorkerContext, frame_timeout: f64) -> Result<(), ScanInterrupt> {
    let catalog = runtime::must(&ctx.control, load_catalog())?;
    ctx.session.menu.catalog = Arc::new(catalog);
    ctx.session.menu.frame_timeout = frame_timeout;
    Ok(())
}

pub fn begin(ctx: &mut WorkerContext) -> Result<(), Error> {
    wait_for_search(ctx)?;
    ctx.session.menu.stage = "initializing".to_string();
    park(ctx)?;

    let hair_row = root_row_of("hair");
    let inspect = |ctx: &WorkerContext| -> Option<RootLayout> {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
    };
    let usable = |layout: Option<RootLayout>| -> bool {
        match (layout, hair_row) {
            (Some(l), Some(hr)) => l.points[hr].y >= ROOT_LAYOUT_MIN_Y,
            _ => false,
        }
    };

    let mut layout = inspect(ctx);
    if !usable(layout) {
        ctx.session.menu.stage = "resetting".to_string();
        rewind_outer(ctx)?;
        layout = inspect(ctx);
        if !usable(layout) {
            return Err(navigation_error("begin: menu unusable after reset"));
        }
    }

    let layout = layout.unwrap();
    let hair_row = hair_row.unwrap();
    if layout.highlighted == hair_row as i32 {
        ctx.session.menu.stage = "resetting".to_string();
        let dresses_row =
            root_row_of("dresses").ok_or_else(|| navigation_error("begin: dresses row missing"))?;
        click_root_row(ctx, dresses_row)?;
        let after = inspect(ctx);
        if after.is_none_or(|a| a.highlighted == hair_row as i32) {
            return Err(navigation_error(
                "begin: dresses click did not move selection",
            ));
        }
    }
    Ok(())
}

fn wait_for_search(ctx: &mut WorkerContext) -> Result<(), Error> {
    let pixels = image::load_memory(
        include_bytes!("../../../../resources/scan/compendium_search.png"),
        "compendium_search.png",
    )?;
    let search = icon_signal(&pixels);
    let deadline = Instant::now() + Duration::from_secs_f64(ctx.session.menu.frame_timeout);
    let target = ctx.session.resources.target;
    let ctrl = &ctx.control;
    let mut after = 0;
    let mut rejection = error("error.page.frame_timeout");

    while let Some(frame) = capture::wait_stable_frame(
        &mut ctx.capture,
        after,
        deadline,
        || window::check(ctrl, &target, true),
        false,
    )? {
        let result = verify_search(&frame.bgr, &search);
        after = frame.source_time;
        ctx.session.menu.last_frame = Some(frame);
        match result {
            Ok(()) => return Ok(()),
            Err(err) => rejection = err,
        }
    }
    Err(rejection)
}

fn verify_search(frame: &BgrImage, search: &FloatImage) -> Result<(), Error> {
    let score = vision::search_header_score(frame, search);
    if score < 0.70 {
        return Err(with_detail(
            error_with(
                "error.page.not_found",
                vec![text_key("scan.page.compendium_search")],
            ),
            format!("search header score={score:.3}"),
        ));
    }

    let selection_border = vision::clothing_selection_border(frame);
    if selection_border >= 9.0 {
        Ok(())
    } else {
        Err(with_detail(
            error("error.page.compendium_clothing_tab"),
            format!("clothing selection border={selection_border:.1}"),
        ))
    }
}

pub fn open_group(ctx: &mut WorkerContext, group: &Group) -> Result<(), Error> {
    let Some(entry) = &group.entry else {
        return Ok(());
    };

    let matched = seek(ctx, group, entry, 1, true)?;
    ctx.session.menu.stage = format!("opening {}", group.definition.id);
    let sent = send_input(ctx, matched.point, 0)?;

    let catalog = ctx.session.menu.catalog.clone();
    wait_navigation(
        ctx,
        sent,
        Some(|img: &BgrImage| selected(&catalog, group, entry, img, true)),
        "navigation_timeout",
    )?;

    let mut count = 0;
    let final_layout = loop {
        let layout = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
        }
        .ok_or_else(|| {
            with_detail(
                error("error.scan.interrupted"),
                format!("navigation_parent_lost: {}", group.definition.id),
            )
        })?;

        if bounds(group, &layout).is_some() {
            break layout;
        }
        if count == MAX_MENU_SCROLLS {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "navigation_reveal_limit",
            ));
        }
        let row = root_row_of(entry.definition.id).ok_or_else(|| {
            with_detail(
                error("error.scan.interrupted"),
                format!("navigation_parent_lost: {}", group.definition.id),
            )
        })?;
        let distance = layout.points[row].y - group.definition.expanded_parent_y;
        if distance <= 0 {
            return Err(with_detail(
                error("error.scan.interrupted"),
                "navigation_child_bounds_unknown",
            ));
        }

        ctx.session.menu.stage = format!("revealing {}", group.definition.id);
        let point = Point::new(OUTER_SCROLL_POINT[0], OUTER_SCROLL_POINT[1]);
        if ensure_wheel_rate(ctx, point)? {
            continue;
        }
        let rate = ctx.session.menu.pixels_per_notch;
        let notches = notches_for(distance, rate, REVEAL_MAX_NOTCHES);
        let boundary = send_scroll(ctx, point, notches)?;
        count += 1;
        wait_navigation_any(ctx, boundary)?;
    };

    let area = bounds(group, &final_layout).ok_or_else(|| {
        with_detail(
            error("error.scan.interrupted"),
            "navigation_child_bounds_unknown",
        )
    })?;
    let has_child = {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        group
            .categories
            .iter()
            .any(|icon| locate(img, icon, &area, true).is_some())
    };
    if !has_child {
        return Err(with_detail(
            error("error.scan.interrupted"),
            "navigation_no_child_icons",
        ));
    }

    seek(ctx, group, &group.categories[0], -1, false)?;
    align_parent(ctx, group)
}

pub fn visit(ctx: &mut WorkerContext, group: &Group, icon: &Icon) -> Result<(), Error> {
    let matched = seek(ctx, group, icon, 1, false)?;
    ctx.session.menu.stage = format!("selecting {}/{}", group.definition.id, icon.definition.id);

    let catalog = ctx.session.menu.catalog.clone();
    let already_selected = selected(
        &catalog,
        group,
        icon,
        &ctx.session.menu.last_frame.as_ref().unwrap().bgr,
        false,
    );
    if !already_selected {
        let sent = send_input(ctx, matched.point, 0)?;
        wait_navigation(
            ctx,
            sent,
            Some(|img: &BgrImage| selected(&catalog, group, icon, img, false)),
            "navigation_timeout",
        )?;
    }

    if !selected(
        &catalog,
        group,
        icon,
        &ctx.session.menu.last_frame.as_ref().unwrap().bgr,
        false,
    ) {
        return Err(with_detail(
            error("error.scan.interrupted"),
            format!("target_lost_after_selection: {}", icon.definition.id),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::i18n;
    use crate::utils::apartment::Apartment;

    #[test]
    fn clothing_highlight_uses_frame_edges_not_icon_brightness() {
        let mut frame = BgrImage::from_raw(960, 160, vec![55; 960 * 160 * 3]);
        frame.fill_rect(crate::vision::Rect::new(43, 66, 36, 32), [255; 3]);
        assert_eq!(vision::clothing_selection_border(&frame), 0.0);

        frame.fill_rect(crate::vision::Rect::new(25, 61, 66, 1), [135; 3]);
        assert_eq!(vision::clothing_selection_border(&frame), 0.0);

        frame.fill_rect(crate::vision::Rect::new(25, 126, 66, 1), [135; 3]);
        assert_eq!(vision::clothing_selection_border(&frame), 80.0);
    }

    #[test]
    fn all_menu_catalog_keys_exist_in_locales() {
        for group in &GROUPS {
            assert!(
                i18n::has_key(&format!("group.{}", group.id)),
                "missing group locale key: {}",
                group.id
            );
            for cat in group.categories {
                assert!(
                    i18n::has_key(&format!("category.{}", cat.id)),
                    "missing category locale key: {}",
                    cat.id
                );
            }
        }
    }

    #[test]
    fn load_real_category_icons_and_locate_match() {
        let _apartment = Apartment::init_mta().expect("WinRT MTA init");
        let catalog = load_catalog().expect("failed to load embedded category icons");
        let total_categories: usize = catalog.groups.iter().map(|g| g.categories.len()).sum();
        assert_eq!(total_categories, 28);

        // Place hair.png inside a synthetic 960x500 BGR canvas matching its corner background color.
        let hair_bgr = image::load_memory(CLOTHING_CATEGORIES[0].png, "hair.png")
            .expect("failed to load hair.png");
        let bg = &hair_bgr.as_bytes()[0..3];
        let mut canvas = Vec::with_capacity(960 * 500 * 3);
        for _ in 0..(960 * 500) {
            canvas.extend_from_slice(bg);
        }
        let ox = 135usize;
        let oy = 126usize;
        for y in 0..hair_bgr.height() {
            let src_start = y * hair_bgr.width() * 3;
            let dst_start = ((oy + y) * 960 + ox) * 3;
            canvas[dst_start..dst_start + hair_bgr.width() * 3]
                .copy_from_slice(&hair_bgr.as_bytes()[src_start..src_start + hair_bgr.width() * 3]);
        }
        let frame = BgrImage::from_raw(960, 500, canvas);
        let hair_icon = vision::find_icon(&catalog, "hair").expect("hair icon missing");
        let matched = locate(&frame, hair_icon, &MENU_RECT, false).expect("hair icon not located");
        assert_eq!(matched.point.x, ox as i32 + hair_icon.definition.size / 2);
        assert_eq!(matched.point.y, oy as i32 + hair_icon.definition.size / 2);
    }
}
