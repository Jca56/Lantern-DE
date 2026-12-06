//! The Date & Time page: the time and zone the system keeps, and a new
//! zone picked from the common ones or found by searching for a city. The
//! zone is the system's own (where `/etc/localtime` points), set through
//! systemd-timedated off the UI thread; it is not a key in `lantern.toml`.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{SystemTime, UNIX_EPOCH};

use lntrn_app::Waker;
use lntrn_math::{Rect, Vec2};
use lntrn_ui::{CursorIcon, FILL, Sense, Ui, WidgetId};

use crate::config::Config;
use crate::kit::{self, Keep, bits, card::ROW_PAD, elide, small_style};
use crate::look;
use crate::timedate::{self, SetError};
use crate::tz::{self, Clocks, Reading, Zone};

/// The common zones, as the people in them call them.
pub const QUICK: [(&str, &str); 8] = [
    ("Eastern", "America/New_York"),
    ("Central", "America/Chicago"),
    ("Mountain", "America/Denver"),
    ("Arizona", "America/Phoenix"),
    ("Pacific", "America/Los_Angeles"),
    ("Alaska", "America/Anchorage"),
    ("Hawaii", "Pacific/Honolulu"),
    ("UTC", "UTC"),
];
/// The most search results shown.
const RESULTS: usize = 8;
/// A quick pick's tile: its height and the narrowest it gets.
const TILE_H: f64 = 96.0;
const TILE_MIN_W: f64 = 190.0;
const TILE_GAP: f64 = 12.0;
const RESULT_H: f64 = 84.0;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// What the page asks of the system, swapped for a stand-in in tests so
/// they never read or touch the real zone.
pub struct System {
    pub current: Box<dyn Fn() -> Option<String>>,
    pub set: Arc<dyn Fn(&str) -> Result<(), SetError> + Send + Sync>,
}

impl Default for System {
    fn default() -> Self {
        let set = |zone: &str| if cfg!(test) { Err(SetError::Failed("tests never set the real zone".into())) } else { timedate::set_timezone(zone) };
        System { current: Box::new(tz::current), set: Arc::new(set) }
    }
}

#[derive(Default)]
pub struct DateTimeState {
    system: System,
    zones: Vec<Zone>,
    loaded: bool,
    clocks: Clocks,
    query: String,
    /// The zone being set, and where timedated's answer comes back.
    setting: Option<(String, Receiver<Result<(), SetError>>)>,
    /// Why the last zone picked didn't take, until it is dismissed or
    /// another one does.
    problem: Option<(String, SetError)>,
    waker: Option<Waker>,
}

impl DateTimeState {
    /// The loop's waker, so timedated's answer shows as it comes.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Whether a zone is still being set.
    fn busy(&self) -> bool {
        self.setting.is_some()
    }

    /// Ask for `zone` on a thread of its own: timedated may need a moment
    /// to start, and the bus is never waited on from the UI thread.
    fn set(&mut self, zone: &str) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        let (set, waker, id) = (self.system.set.clone(), self.waker.clone(), zone.to_owned());
        let spawned = std::thread::Builder::new().name("timezone".into()).spawn(move || {
            let _ = tx.send(set(&id));
            if let Some(w) = waker {
                w.wake();
            }
        });
        match spawned {
            Ok(_) => {
                self.problem = None;
                self.setting = Some((zone.to_owned(), rx));
            }
            Err(e) => self.problem = Some((zone.to_owned(), SetError::Failed(format!("no thread to ask on ({e})")))),
        }
    }

    /// Take timedated's answer, if it has come.
    fn collect(&mut self) {
        let Some((_, rx)) = &self.setting else { return };
        let answer = match rx.try_recv() {
            Ok(answer) => answer,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(SetError::Failed("the request went away unanswered".into())),
        };
        if let (Some((zone, _)), Err(e)) = (self.setting.take(), answer) {
            self.problem = Some((zone, e));
        }
    }
}

/// `9:27 PM`, or `21:27` on a 24-hour clock.
fn time_text(r: &Reading, hour24: bool) -> String {
    if hour24 {
        return format!("{:02}:{:02}", r.hour, r.minute);
    }
    let h = match r.hour % 12 {
        0 => 12,
        h => h,
    };
    format!("{h}:{:02} {}", r.minute, if r.hour < 12 { "AM" } else { "PM" })
}

/// `Sat, Dec 5`.
fn date_text(r: &Reading) -> String {
    format!("{}, {} {}", WEEKDAYS[r.weekday as usize % 7], MONTHS[(r.month as usize).clamp(1, 12) - 1], r.day)
}

/// `Denver, United States`, or the zone's city alone when the list
/// doesn't have it.
fn place(zones: &[Zone], id: &str) -> String {
    match zones.iter().find(|z| tz::same(&z.id, id)) {
        Some(z) if !z.country.is_empty() => format!("{}, {}", z.city, z.country),
        Some(z) => z.city.clone(),
        None => tz::city_of(id),
    }
}

/// The page. Nothing on it is in `lantern.toml`, so it never marks the
/// config changed.
pub fn draw(cfg: &Config, st: &mut DateTimeState, ui: &mut Ui) {
    if !st.loaded {
        st.zones = tz::list();
        st.loaded = true;
    }
    st.collect();
    let now = tz::now();
    let hour24 = cfg.control_center.clock_24h;
    let current = (st.system.current)();
    let setting = st.setting.as_ref().map(|s| s.0.clone());

    kit::caption(ui, "Now");
    kit::card(ui, "now", |c| {
        let reading = current.as_deref().and_then(|id| st.clocks.at(id, now));
        let (time, zone) = match (&current, &reading) {
            (Some(id), Some(r)) => (format!("{}  ·  {}", time_text(r, hour24), date_text(r)), format!("{}  ·  {}", place(&st.zones, id), tz::long_label(&r.offset))),
            (Some(id), None) => ("Unknown".to_owned(), place(&st.zones, id)),
            (None, _) => ("Unknown".to_owned(), "Not set".to_owned()),
        };
        c.value("Local time", "", &time);
        c.value("Time zone", "", &zone);
    });
    if let Some(text) = st.problem.as_ref().map(|(zone, e)| e.message(zone)) {
        ui.space(ui.m.px(10.0));
        if bits::banner(ui, "problem", &text, look::warn()) {
            st.problem = None;
        }
    }

    kit::caption(ui, "Common zones");
    let mut picked = quick(ui, &mut st.clocks, current.as_deref(), setting.as_deref(), now, hour24);

    kit::caption(ui, "Find a city");
    kit::card(ui, "search", |c| {
        c.text("Search", "A city, a country, or a zone such as Europe/Paris.", &mut st.query, "Denver, Tokyo, Berlin…");
        let hits = tz::search(&st.zones, &st.query, RESULTS);
        if hits.is_empty() && !st.query.trim().is_empty() {
            c.value("No zone matches", "Try the nearest big city.", "");
        }
        for zone in hits {
            let reading = st.clocks.at(&zone.id, now);
            let on = current.as_deref().is_some_and(|id| tz::same(id, &zone.id));
            let h = c.ui.m.px(RESULT_H);
            if c.block(h, |ui, rect| result(ui, rect, zone, reading.as_ref(), hour24, on, setting.as_deref())) {
                picked = Some(zone.id.clone());
            }
        }
    });
    kit::note(ui, "This sets the zone for the whole system, as timedatectl does. The Control Center clock follows within a minute; apps that read the zone only as they start pick it up the next time they run.");

    if let Some(zone) = picked
        && !current.as_deref().is_some_and(|id| tz::same(id, &zone))
    {
        st.set(&zone);
        ui.state.request_rebuild = true;
    }
    // The clocks on the page turn with the minute.
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    ui.state.request_redraw_after(60.0 - secs % 60.0 + 0.05);
}

/// The common zones as a grid of tiles, each with the time there; the one
/// the system is in lit. The zone of a tile pressed, while none is being
/// set.
fn quick(ui: &mut Ui, clocks: &mut Clocks, current: Option<&str>, setting: Option<&str>, now: i64, hour24: bool) -> Option<String> {
    let m = ui.m;
    let (w, gap) = (ui.avail_width(), m.px(TILE_GAP));
    let cols = ((w + gap) / (m.px(TILE_MIN_W) + gap)).floor().clamp(2.0, 4.0) as usize;
    let rows = QUICK.len().div_ceil(cols);
    let tile_w = ((w - gap * (cols - 1) as f64) / cols as f64).floor();
    let tile_h = m.px(TILE_H);
    let area = ui.alloc(Vec2::new(FILL, rows as f64 * tile_h + (rows - 1) as f64 * gap));
    ui.push_id("quick");
    let mut picked = None;
    for (i, &(name, id)) in QUICK.iter().enumerate() {
        let at = Vec2::new(area.min.x + (i % cols) as f64 * (tile_w + gap), area.min.y + (i / cols) as f64 * (tile_h + gap));
        let rect = Rect::from_min_size(at, Vec2::new(tile_w, tile_h));
        let sub = if setting == Some(id) {
            "Setting…".to_owned()
        } else {
            clocks.at(id, now).map_or_else(String::new, |r| format!("{}  ·  {}", time_text(&r, hour24), tz::short_label(&r.offset)))
        };
        let on = current.is_some_and(|c| tz::same(c, id));
        let wid = ui.id(id);
        if tile(ui, wid, rect, name, &sub, on, setting.is_none()) {
            picked = Some(id.to_owned());
        }
    }
    ui.pop_id();
    picked
}

/// One quick pick: its name over the time there. `true` when pressed.
fn tile(ui: &mut Ui, id: WidgetId, rect: Rect, name: &str, sub: &str, on: bool, enabled: bool) -> bool {
    let m = ui.m;
    let (hovered, clicked) = press(ui, id, rect, enabled);
    let accent = ui.theme.accent;
    let radius = m.px(14.0);
    let face = if on {
        accent.lerp(look::card(), 0.8)
    } else if hovered {
        look::lift(look::card(), 1.35)
    } else {
        look::card()
    };
    ui.draw.rounded_rect(rect, radius, face);
    ui.draw.stroke_rect(rect, m.px(if on { 2.0 } else { 1.0 }), radius, if on || hovered { accent } else { look::line() });
    let (style, small) = (ui.text_style().bold(), small_style(ui));
    let (lh, sh) = (f64::from(style.line_height()), f64::from(small.line_height()));
    let top = (rect.center().y - (lh + sh) * 0.5).round();
    let pad = m.px(18.0);
    let line = |y: f64, h: f64| Rect::new(Vec2::new(rect.min.x + pad, y), Vec2::new(rect.max.x - pad, y + h));
    ui.text_in_rect(name, &style, line(top, lh), look::text());
    ui.text_in_rect(sub, &small, line(top + lh, sh), if on { look::text() } else { look::text_dim() });
    ui.focus_ring(id, rect);
    clicked
}

/// One search result across `rect`: the city over its country and note,
/// and the time there at the right. `true` when pressed.
fn result(ui: &mut Ui, rect: Rect, zone: &Zone, reading: Option<&Reading>, hour24: bool, on: bool, setting: Option<&str>) -> bool {
    let m = ui.m;
    let id = ui.id(&zone.id);
    let (hovered, clicked) = press(ui, id, rect, setting.is_none());
    if hovered {
        ui.draw.rounded_rect(rect.shrink(m.px(4.0)), m.px(10.0), look::wash(0.07));
    }
    let pad = m.px(ROW_PAD);
    let (style, small) = (ui.text_style(), small_style(ui));
    let right = if setting == Some(zone.id.as_str()) {
        "Setting…".to_owned()
    } else {
        reading.map_or_else(String::new, |r| format!("{}  ·  {}", time_text(r, hour24), tz::short_label(&r.offset)))
    };
    let right_w = ui.measure(&right, &small);
    let mut text_right = rect.max.x - pad - right_w - m.px(20.0);
    ui.text_right(&right, &small, Rect::new(Vec2::new(text_right, rect.min.y), Vec2::new(rect.max.x - pad, rect.max.y)), look::text_dim());
    if on {
        let (w, accent) = (bits::badge_width(ui, "Current"), ui.theme.accent);
        text_right -= w;
        bits::badge(ui, text_right, rect.center().y, "Current", accent);
        text_right -= m.px(16.0);
    }
    let left = rect.min.x + pad;
    let room = (text_right - left).max(1.0);
    let (lh, sh) = (f64::from(style.line_height()), f64::from(small.line_height()));
    let top = (rect.center().y - (lh + sh) * 0.5).round();
    let line = |y: f64, h: f64| Rect::new(Vec2::new(left, y), Vec2::new(left + room, y + h));
    let city = elide(ui, &zone.city, &style, room, Keep::Start);
    ui.text_in_rect(&city, &style, line(top, lh), look::text());
    let about = [zone.country.as_str(), zone.note.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  ·  ");
    let about = elide(ui, &about, &small, room, Keep::Start);
    ui.text_in_rect(&about, &small, line(top + lh, sh), look::text_dim());
    ui.focus_ring(id, rect);
    clicked
}

/// A click target over `rect` that the keyboard can reach too: whether
/// it is hovered, and whether it was pressed. Not `enabled`, it senses
/// nothing.
fn press(ui: &mut Ui, id: WidgetId, rect: Rect, enabled: bool) -> (bool, bool) {
    if !enabled {
        ui.interact(id, rect, Sense::NONE);
        return (false, false);
    }
    let mut r = ui.interact(id, rect, Sense::CLICK);
    ui.focusable(id, rect);
    ui.key_click(id, &mut r);
    if r.hovered {
        ui.state.cursor_icon = CursorIcon::Pointer;
    }
    (r.hovered, r.clicked)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use lntrn_ui::testing::Harness;

    use super::*;

    const ZONE_TAB: &str = "US\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\nUS\t+394421-1045903\tAmerica/Denver\tMountain (most areas)\nJP\t+353916+1394441\tAsia/Tokyo\n";

    /// The page on a stand-in system that starts in New York: it takes
    /// any zone it is asked for, or refuses with `refuse`. Also the zones
    /// it was asked for, in order.
    fn page(refuse: Option<SetError>) -> (DateTimeState, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::<String>::new()));
        let (read, write) = (asked.clone(), asked.clone());
        let current = move || Some(read.lock().unwrap().last().cloned().unwrap_or_else(|| "America/New_York".to_owned()));
        let set = move |zone: &str| {
            let mut asked = write.lock().unwrap();
            match &refuse {
                Some(e) => Err(e.clone()),
                None => {
                    asked.push(zone.to_owned());
                    Ok(())
                }
            }
        };
        let st = DateTimeState { system: System { current: Box::new(current), set: Arc::new(set) }, zones: tz::from_tables(ZONE_TAB, "US\tUnited States\nJP\tJapan\n"), loaded: true, ..DateTimeState::default() };
        (st, asked)
    }

    fn harness() -> Harness {
        let mut h = Harness::new(1000.0, 1600.0);
        h.theme = look::theme(look::GOLD);
        h
    }

    /// Draw until the stand-in has answered.
    fn answered(h: &mut Harness, cfg: &Config, st: &mut DateTimeState) {
        for _ in 0..400 {
            h.settle(4, |ui| draw(cfg, st, ui));
            if !st.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no answer came");
    }

    fn quick_tile(id: &str) -> WidgetId {
        WidgetId::ROOT.with("quick").with(id)
    }

    fn result_row(id: &str) -> WidgetId {
        WidgetId::ROOT.with("search").with(id)
    }

    #[test]
    fn a_quick_pick_sets_the_zone_and_the_current_one_does_nothing() {
        let cfg = Config::empty();
        let (mut st, asked) = page(None);
        let mut h = harness();
        h.settle(4, |ui| draw(&cfg, &mut st, ui));
        // Already in Eastern: nothing to ask.
        h.click_on(quick_tile("America/New_York"), |ui| draw(&cfg, &mut st, ui));
        assert!(!st.busy() && asked.lock().unwrap().is_empty());
        h.click_on(quick_tile("America/Denver"), |ui| draw(&cfg, &mut st, ui));
        answered(&mut h, &cfg, &mut st);
        assert_eq!(*asked.lock().unwrap(), ["America/Denver"]);
        assert!(st.problem.is_none());
    }

    #[test]
    fn a_search_lists_the_zones_that_match_and_a_click_sets_one() {
        let cfg = Config::empty();
        let (mut st, asked) = page(None);
        let mut h = harness();
        h.settle(4, |ui| draw(&cfg, &mut st, ui));
        assert!(h.rect_of(result_row("Asia/Tokyo")).is_none(), "nothing listed before a search");
        h.click_on(WidgetId::ROOT.with("search").with("Search"), |ui| draw(&cfg, &mut st, ui));
        h.type_text("japan");
        h.settle(4, |ui| draw(&cfg, &mut st, ui));
        assert_eq!(st.query, "japan");
        assert!(h.rect_of(result_row("America/Denver")).is_none());
        h.click_on(result_row("Asia/Tokyo"), |ui| draw(&cfg, &mut st, ui));
        answered(&mut h, &cfg, &mut st);
        assert_eq!(*asked.lock().unwrap(), ["Asia/Tokyo"]);
    }

    #[test]
    fn a_refusal_says_what_to_do_until_dismissed() {
        let cfg = Config::empty();
        let (mut st, asked) = page(Some(SetError::NeedsPermission));
        let mut h = harness();
        h.settle(4, |ui| draw(&cfg, &mut st, ui));
        h.click_on(quick_tile("America/Denver"), |ui| draw(&cfg, &mut st, ui));
        answered(&mut h, &cfg, &mut st);
        assert!(asked.lock().unwrap().is_empty(), "still in New York");
        assert_eq!(st.problem, Some(("America/Denver".to_owned(), SetError::NeedsPermission)));
        h.click_on(WidgetId::ROOT.with("problem").with("dismiss"), |ui| draw(&cfg, &mut st, ui));
        assert!(st.problem.is_none());
    }

    fn at(hour: u32, minute: u32) -> Reading {
        Reading { offset: tz::Offset { abbr: "MST".into(), utoff: -25200 }, year: 2026, month: 12, day: 5, weekday: 6, hour, minute }
    }

    #[test]
    fn times_and_dates_read_as_a_clock_does() {
        assert_eq!(time_text(&at(21, 27), false), "9:27 PM");
        assert_eq!(time_text(&at(0, 5), false), "12:05 AM");
        assert_eq!(time_text(&at(12, 0), false), "12:00 PM");
        assert_eq!(time_text(&at(9, 5), true), "09:05");
        assert_eq!(date_text(&at(21, 27)), "Sat, Dec 5");
    }

    #[test]
    fn a_place_is_its_city_and_country() {
        let zones = tz::from_tables("US\t+3944-10459\tAmerica/Denver\tMountain (most areas)\n", "US\tUnited States\n");
        assert_eq!(place(&zones, "America/Denver"), "Denver, United States");
        assert_eq!(place(&zones, "Etc/UTC"), "UTC");
        assert_eq!(place(&zones, "Europe/Isle_of_Man"), "Isle of Man");
    }
}
