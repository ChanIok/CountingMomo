pub mod constants;
pub mod vision;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::POINT;

use crate::core::{Error, Message, arg, error, error_with, message, message_with, text_key};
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
use crate::utils::{file, image, timer};
use crate::vision::{BgrImage, FloatImage, Point};

#[derive(Debug, Clone, Copy)]
pub struct IconDefinition {
    pub id: &'static str,
    pub size: i32,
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
    pub stage: Message,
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
    IconDefinition {
        id: "hair",
        size: 37,
    },
    IconDefinition {
        id: "dresses",
        size: 37,
    },
    IconDefinition {
        id: "outerwear",
        size: 37,
    },
    IconDefinition {
        id: "tops",
        size: 37,
    },
    IconDefinition {
        id: "bottoms",
        size: 37,
    },
    IconDefinition {
        id: "socks",
        size: 37,
    },
    IconDefinition {
        id: "shoes",
        size: 37,
    },
];

static ACCESSORIES_CATEGORIES: [IconDefinition; 16] = [
    IconDefinition {
        id: "hair_accessories",
        size: 29,
    },
    IconDefinition {
        id: "headwear",
        size: 29,
    },
    IconDefinition {
        id: "earrings",
        size: 29,
    },
    IconDefinition {
        id: "neckwear",
        size: 29,
    },
    IconDefinition {
        id: "bracelets",
        size: 29,
    },
    IconDefinition {
        id: "chokers",
        size: 29,
    },
    IconDefinition {
        id: "gloves",
        size: 32,
    },
    IconDefinition {
        id: "face_decorations",
        size: 29,
    },
    IconDefinition {
        id: "chest_accessories",
        size: 29,
    },
    IconDefinition {
        id: "pendants",
        size: 29,
    },
    IconDefinition {
        id: "backpieces",
        size: 29,
    },
    IconDefinition {
        id: "rings",
        size: 29,
    },
    IconDefinition {
        id: "arm_decorations",
        size: 29,
    },
    IconDefinition {
        id: "handhelds",
        size: 29,
    },
    IconDefinition {
        id: "body_paint",
        size: 29,
    },
    IconDefinition {
        id: "shapeshifting_accessories",
        size: 32,
    },
];

static MAKEUP_CATEGORIES: [IconDefinition; 5] = [
    IconDefinition {
        id: "base_makeup",
        size: 29,
    },
    IconDefinition {
        id: "eyebrows",
        size: 29,
    },
    IconDefinition {
        id: "eyelashes",
        size: 29,
    },
    IconDefinition {
        id: "contact_lenses",
        size: 29,
    },
    IconDefinition {
        id: "lips",
        size: 29,
    },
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
        entry: Some(IconDefinition {
            id: "accessories",
            size: 37,
        }),
        categories: &ACCESSORIES_CATEGORIES,
    },
    GroupDefinition {
        id: "makeup",
        expanded_parent_y: 204,
        viewport_bottom_offset: 279,
        bottom_fade_inset: 45,
        entry: Some(IconDefinition {
            id: "makeup",
            size: 37,
        }),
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
        return Err(error("error.window.invalid_wheel_amount"));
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
        return Err(error("error.window.invalid_wheel_amount"));
    }
    if notches < 0 {
        send_wheel_steps(ctx, point, notches)
    } else {
        send_input(ctx, point, notches)
    }
}

fn wait_navigation<P>(
    ctx: &mut WorkerContext,
    mut after_source_time: i64,
    predicate: Option<P>,
    timeout_key: &str,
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
                err.related.push(Error {
                    message: ctx.session.menu.stage.clone(),
                    detail: String::new(),
                    related: Vec::new(),
                });
                return Err(err);
            }
        };

        let Some(frame) = frame else {
            return Err(Error {
                message: message(timeout_key),
                detail: String::new(),
                related: vec![Error {
                    message: ctx.session.menu.stage.clone(),
                    detail: String::new(),
                    related: Vec::new(),
                }],
            });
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

    Err(Error {
        message: message(timeout_key),
        detail: String::new(),
        related: vec![Error {
            message: ctx.session.menu.stage.clone(),
            detail: String::new(),
            related: Vec::new(),
        }],
    })
}

fn wait_navigation_any(ctx: &mut WorkerContext, after_source_time: i64) -> Result<Frame, Error> {
    wait_navigation::<fn(&BgrImage) -> bool>(
        ctx,
        after_source_time,
        None,
        "error.navigation.timeout",
    )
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

    ctx.session.menu.stage = message("navigation.stage.calibrating");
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
        return Err(error("error.navigation.calibration_failed"));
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
        "error.navigation.calibration_failed",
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
        return Err(error("error.navigation.calibration_failed"));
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
        error_with(
            "error.navigation.parent_lost",
            vec![text_key(format!("group.{}", group.definition.id))],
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

    Err(error_with(
        "error.navigation.child_bounds_unknown",
        vec![text_key(format!("group.{}", group.definition.id))],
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
        .ok_or_else(|| error("error.navigation.menu_not_found"))?;

        if (after.origin - OUTER_TOP_ORIGIN).abs() <= OUTER_TOP_TOLERANCE {
            return Ok(());
        }
        if let Some(prev) = before
            && (after.origin - prev.origin).abs() <= LAYOUT_ANCHOR_TOLERANCE
        {
            return Ok(());
        }
    }
    Err(error("error.navigation.menu_not_found"))
}

fn click_root_row(ctx: &mut WorkerContext, row: usize) -> Result<(), Error> {
    let layout = {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
    };
    let Some(layout) = layout else {
        return Err(error("error.navigation.menu_not_found"));
    };
    if row >= layout.points.len() {
        return Err(error("error.navigation.menu_not_found"));
    }
    let point = layout.points[row];
    if point.y - ROOT_HALF_SIZE < MENU_RECT[1] || point.y + ROOT_HALF_SIZE >= MENU_RECT[3] {
        return Err(error("error.navigation.menu_not_found"));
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
    ctx.session.menu.stage = message_with(
        "navigation.stage.seeking",
        vec![
            text_key(format!("group.{}", group.definition.id)),
            text_key(format!(
                "{}.{}",
                if root { "group" } else { "category" },
                icon.definition.id
            )),
        ],
    );

    let mut retried_bounds = false;
    let mut count = 0;
    while count <= MAX_MENU_SCROLLS {
        window::check(&ctx.control, &ctx.session.resources.target, true)?;

        let (layout, area, direct_match, expected) = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            let flat = gray_float(img);
            let layout =
                infer_root_layout(&ctx.session.menu.catalog, img, &flat).ok_or_else(|| {
                    error_with(
                        "error.navigation.bounds_unknown",
                        vec![text_key(format!("group.{}", group.definition.id))],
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
            return Err(error_with(
                "error.navigation.bounds_unknown",
                vec![text_key(format!("group.{}", group.definition.id))],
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

    Err(error_with(
        "error.navigation.seek_limit",
        vec![text_key(format!(
            "{}.{}",
            if root { "group" } else { "category" },
            icon.definition.id
        ))],
    ))
}

fn load_catalog(directory: &Path) -> Result<Catalog, Error> {
    let make_icon = |definition: &'static IconDefinition| -> Result<Icon, Error> {
        let pixels = image::load(&directory.join(format!("{}.png", definition.id)))?;
        if pixels.width() as i32 != definition.size || pixels.height() as i32 != definition.size {
            return Err(error_with(
                "error.navigation.invalid_icon_geometry",
                vec![arg(definition.id)],
            ));
        }
        let signal = icon_signal(&pixels);
        if signal.l2_norm() == 0.0 {
            return Err(error_with(
                "error.navigation.empty_icon",
                vec![arg(definition.id)],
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
    let root = runtime::must(&ctx.control, file::executable_directory())?;
    let catalog = runtime::must(
        &ctx.control,
        load_catalog(&root.join("resources/categories")),
    )?;
    ctx.session.menu.catalog = Arc::new(catalog);
    ctx.session.menu.frame_timeout = frame_timeout;
    Ok(())
}

pub fn begin(ctx: &mut WorkerContext) -> Result<(), Error> {
    ctx.session.menu.stage = message("navigation.stage.initializing");
    park(ctx)?;
    ctx.session.menu.stage = message("navigation.stage.waiting_initial");
    wait_navigation_any(ctx, capture::source_time())?;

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
        ctx.session.menu.stage = message("navigation.stage.resetting");
        rewind_outer(ctx)?;
        layout = inspect(ctx);
        if !usable(layout) {
            return Err(error("error.navigation.menu_not_found"));
        }
    }

    let layout = layout.unwrap();
    let hair_row = hair_row.unwrap();
    if layout.highlighted == hair_row as i32 {
        ctx.session.menu.stage = message("navigation.stage.resetting");
        let dresses_row =
            root_row_of("dresses").ok_or_else(|| error("error.navigation.menu_not_found"))?;
        click_root_row(ctx, dresses_row)?;
        let after = inspect(ctx);
        if after.is_none_or(|a| a.highlighted == hair_row as i32) {
            return Err(error("error.navigation.menu_not_found"));
        }
    }
    Ok(())
}

pub fn open_group(ctx: &mut WorkerContext, group: &Group) -> Result<(), Error> {
    let Some(entry) = &group.entry else {
        return Ok(());
    };

    let matched = seek(ctx, group, entry, 1, true)?;
    ctx.session.menu.stage = message_with(
        "navigation.stage.opening",
        vec![text_key(format!("group.{}", group.definition.id))],
    );
    let sent = send_input(ctx, matched.point, 0)?;

    let catalog = ctx.session.menu.catalog.clone();
    wait_navigation(
        ctx,
        sent,
        Some(|img: &BgrImage| selected(&catalog, group, entry, img, true)),
        "error.navigation.timeout",
    )?;

    let mut count = 0;
    let final_layout = loop {
        let layout = {
            let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
            infer_root_layout(&ctx.session.menu.catalog, img, &gray_float(img))
        }
        .ok_or_else(|| {
            error_with(
                "error.navigation.parent_lost",
                vec![text_key(format!("group.{}", group.definition.id))],
            )
        })?;

        if bounds(group, &layout).is_some() {
            break layout;
        }
        if count == MAX_MENU_SCROLLS {
            return Err(error("error.navigation.reveal_limit"));
        }
        let row = root_row_of(entry.definition.id).ok_or_else(|| {
            error_with(
                "error.navigation.parent_lost",
                vec![text_key(format!("group.{}", group.definition.id))],
            )
        })?;
        let distance = layout.points[row].y - group.definition.expanded_parent_y;
        if distance <= 0 {
            return Err(error("error.navigation.child_bounds_unknown"));
        }

        ctx.session.menu.stage = message_with(
            "navigation.stage.revealing",
            vec![text_key(format!("group.{}", group.definition.id))],
        );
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

    let area = bounds(group, &final_layout)
        .ok_or_else(|| error("error.navigation.child_bounds_unknown"))?;
    let has_child = {
        let img = &ctx.session.menu.last_frame.as_ref().unwrap().bgr;
        group
            .categories
            .iter()
            .any(|icon| locate(img, icon, &area, true).is_some())
    };
    if !has_child {
        return Err(error("error.navigation.no_child_icons"));
    }

    seek(ctx, group, &group.categories[0], -1, false)?;
    align_parent(ctx, group)
}

pub fn visit(ctx: &mut WorkerContext, group: &Group, icon: &Icon) -> Result<(), Error> {
    let matched = seek(ctx, group, icon, 1, false)?;
    ctx.session.menu.stage = message_with(
        "navigation.stage.selecting",
        vec![
            text_key(format!("group.{}", group.definition.id)),
            text_key(format!("category.{}", icon.definition.id)),
        ],
    );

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
            "error.navigation.timeout",
        )?;
    }

    if !selected(
        &catalog,
        group,
        icon,
        &ctx.session.menu.last_frame.as_ref().unwrap().bgr,
        false,
    ) {
        return Err(error("error.navigation.target_lost_after_selection"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::i18n;
    use std::path::PathBuf;
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};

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
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let cat_dir = manifest_dir.join("resources/categories");
        let catalog = load_catalog(&cat_dir).expect("failed to load real category icons");
        let total_categories: usize = catalog.groups.iter().map(|g| g.categories.len()).sum();
        assert_eq!(total_categories, 28);

        // Place hair.png inside a synthetic 960x500 BGR canvas matching its corner background color.
        let hair_bgr = image::load(&cat_dir.join("hair.png")).expect("failed to load hair.png");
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

        unsafe { CoUninitialize() };
    }
}
