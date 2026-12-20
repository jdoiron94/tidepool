//! A widget showing one monitor's frozen frame, dimmed outside the selection.
//!
//! Drag to draw a selection, or drag inside it to move it. Releasing the mouse button emits
//! `drag-finished` and double-clicking the selection emits `confirmed`; the selector decides what
//! either means. Keyboard handling also lives in the selector, which sees every monitor.
//!
//! While the pointer is placing a corner, a magnifier next to it shows the frame around it
//! enlarged, with the logical unit under the pointer outlined. A selection's corners round
//! outwards to whole units, so that unit is always inside the selection.

use std::cell::{Cell, RefCell};

use gtk::{gdk, glib, graphene, gsk, prelude::*, subclass::prelude::*};
use tidepool_capture::{Point, Rect};

const DIM: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 0.5);
const LABEL_BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 0.75);
const LABEL_PADDING_X: f32 = 10.0;
const LABEL_PADDING_Y: f32 = 4.0;
/// Space between the selection and its size label.
const LABEL_GAP: f32 = 8.0;
const HINT_TOP: f32 = 24.0;
/// How far the pointer must move before a press becomes a selection, if GTK's settings don't say.
const DEFAULT_DRAG_THRESHOLD: i32 = 8;
/// How many times the magnifier enlarges the frame.
const MAGNIFIER_ZOOM: f32 = 8.0;
/// How many logical units of the frame the magnifier shows across. Odd, so the unit under the
/// pointer is in the middle.
const MAGNIFIER_UNITS: f32 = 17.0;
const MAGNIFIER_SIZE: f32 = MAGNIFIER_UNITS * MAGNIFIER_ZOOM;
/// Space between the pointer and the magnifier.
const MAGNIFIER_GAP: f32 = 24.0;
const MAGNIFIER_RADIUS: f32 = 12.0;
/// Behind the frame, where the magnifier reaches past the monitor's edge.
const MAGNIFIER_BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.12, 0.12, 0.12, 1.0);
const MAGNIFIER_BORDER: gdk::RGBA = gdk::RGBA::new(1.0, 1.0, 1.0, 0.6);
const MAGNIFIER_SHADOW: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 0.5);
/// Over the row and column through the unit under the pointer.
const CROSSHAIR: gdk::RGBA = gdk::RGBA::new(1.0, 1.0, 1.0, 0.25);

#[derive(Debug, Clone, Copy)]
enum Drag {
    Create { start: Point },
    Move { origin: Rect },
}

mod imp {
    use std::sync::OnceLock;

    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default)]
    pub struct SelectionArea {
        pub(super) frame: RefCell<Option<gdk::Texture>>,
        /// Frame pixels per logical unit, for showing the selection's size in pixels.
        pub(super) pixel_scale: Cell<f64>,
        pub(super) selection: Cell<Option<Rect>>,
        /// Shown at the top while there's no selection.
        pub(super) hint: Cell<&'static str>,
        drag: Cell<Option<Drag>>,
        hovering_selection: Cell<bool>,
        /// Where the pointer is, while it's over this monitor.
        pointer: Cell<Option<Point>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SelectionArea {
        const NAME: &'static str = "TidepoolSelectionArea";
        type Type = super::SelectionArea;
        type ParentType = gtk::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("selection-area");
        }
    }

    impl ObjectImpl for SelectionArea {
        fn constructed(&self) {
            self.parent_constructed();
            let obj = self.obj();
            obj.set_cursor_from_name(Some("crosshair"));

            let drag = gtk::GestureDrag::new();
            drag.connect_drag_begin(glib::clone!(
                #[weak]
                obj,
                move |_, x, y| obj.imp().begin_drag(Point::new(x, y))
            ));
            drag.connect_drag_update(glib::clone!(
                #[weak]
                obj,
                move |_, dx, dy| obj.imp().update_drag(dx, dy)
            ));
            drag.connect_drag_end(glib::clone!(
                #[weak]
                obj,
                move |_, _, _| obj.imp().end_drag()
            ));
            obj.add_controller(drag);

            let click = gtk::GestureClick::new();
            click.connect_pressed(glib::clone!(
                #[weak]
                obj,
                move |_, presses, x, y| {
                    let inside = obj
                        .selection()
                        .is_some_and(|selection| selection.contains(Point::new(x, y)));
                    if presses == 2 && inside {
                        obj.emit_by_name::<()>("confirmed", &[]);
                    }
                }
            ));
            obj.add_controller(click);

            let motion = gtk::EventControllerMotion::new();
            motion.connect_enter(glib::clone!(
                #[weak]
                obj,
                move |_, x, y| obj.imp().pointer_moved(Point::new(x, y))
            ));
            motion.connect_motion(glib::clone!(
                #[weak]
                obj,
                move |_, x, y| obj.imp().pointer_moved(Point::new(x, y))
            ));
            motion.connect_leave(glib::clone!(
                #[weak]
                obj,
                move |_| obj.imp().set_pointer(None)
            ));
            obj.add_controller(motion);
        }

        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| {
                vec![
                    // The user started drawing or moving a selection on this monitor.
                    Signal::builder("drag-started").build(),
                    // The user released the mouse button after drawing or moving a selection.
                    Signal::builder("drag-finished").build(),
                    // The user double-clicked the selection.
                    Signal::builder("confirmed").build(),
                ]
            })
        }
    }

    impl WidgetImpl for SelectionArea {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            let whole = graphene::Rect::new(0.0, 0.0, width, height);

            if let Some(frame) = self.frame.borrow().as_ref() {
                snapshot.append_texture(frame, &whole);
            }

            match obj.selection() {
                Some(selection) => self.draw_selection(snapshot, selection, (width, height)),
                None => {
                    snapshot.append_color(&DIM, &whole);
                    self.draw_label(snapshot, self.hint.get(), |label_width, _| {
                        ((width - label_width) / 2.0, HINT_TOP)
                    });
                }
            }
            self.draw_magnifier(snapshot, (width, height));
        }
    }

    impl SelectionArea {
        fn draw_selection(&self, snapshot: &gtk::Snapshot, selection: Rect, area: (f32, f32)) {
            let (width, height) = area;
            let (x, y) = (selection.x as f32, selection.y as f32);
            let (right, bottom) = (selection.right() as f32, selection.bottom() as f32);
            for dimmed in [
                graphene::Rect::new(0.0, 0.0, width, y),
                graphene::Rect::new(0.0, bottom, width, height - bottom),
                graphene::Rect::new(0.0, y, x, bottom - y),
                graphene::Rect::new(right, y, width - right, bottom - y),
            ] {
                if dimmed.width() > 0.0 && dimmed.height() > 0.0 {
                    snapshot.append_color(&DIM, &dimmed);
                }
            }

            // Drawn just outside the selection, so its edges stay visible.
            let accent = adw::StyleManager::default().accent_color_rgba();
            let outline = graphene::Rect::new(x - 1.0, y - 1.0, right - x + 2.0, bottom - y + 2.0);
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(outline, 0.0),
                &[1.0; 4],
                &[accent; 4],
            );

            let size = self.pixel_size(selection);
            let text = format!("{} × {}", size.0, size.1);
            self.draw_label(snapshot, &text, |label_width, label_height| {
                label_position(selection, (label_width, label_height), (width, height))
            });
        }

        /// Whether the magnifier is shown: while the pointer is over this monitor and placing a
        /// corner, but not while it's over the selection, where dragging moves it.
        fn shows_magnifier(&self) -> bool {
            self.pointer.get().is_some()
                && !self.hovering_selection.get()
                && !matches!(self.drag.get(), Some(Drag::Move { .. }))
        }

        fn draw_magnifier(&self, snapshot: &gtk::Snapshot, area: (f32, f32)) {
            let Some(pointer) = self.pointer.get().filter(|_| self.shows_magnifier()) else {
                return;
            };
            let frame = self.frame.borrow();
            let Some(frame) = frame.as_ref() else {
                return;
            };

            let (x, y) = magnifier_position(pointer, area);
            let bounds = graphene::Rect::new(x, y, MAGNIFIER_SIZE, MAGNIFIER_SIZE);
            let rounded = gsk::RoundedRect::from_rect(bounds, MAGNIFIER_RADIUS);
            snapshot.append_outset_shadow(&rounded, &MAGNIFIER_SHADOW, 0.0, 2.0, 0.0, 8.0);
            snapshot.push_rounded_clip(&rounded);
            snapshot.append_color(&MAGNIFIER_BACKGROUND, &bounds);

            // The frame, enlarged so the middle of the unit under the pointer is in the middle.
            let half = MAGNIFIER_ZOOM / 2.0;
            let (centre_x, centre_y) = (x + MAGNIFIER_SIZE / 2.0, y + MAGNIFIER_SIZE / 2.0);
            let unit_x = pointer.x.floor() as f32;
            let unit_y = pointer.y.floor() as f32;
            snapshot.append_scaled_texture(
                frame,
                gsk::ScalingFilter::Nearest,
                &graphene::Rect::new(
                    centre_x - unit_x * MAGNIFIER_ZOOM - half,
                    centre_y - unit_y * MAGNIFIER_ZOOM - half,
                    area.0 * MAGNIFIER_ZOOM,
                    area.1 * MAGNIFIER_ZOOM,
                ),
            );

            // A crosshair along the unit's row and column, leaving the unit itself clear.
            let (unit_left, unit_top) = (centre_x - half, centre_y - half);
            let (unit_right, unit_bottom) = (centre_x + half, centre_y + half);
            for band in [
                graphene::Rect::new(x, unit_top, unit_left - x, MAGNIFIER_ZOOM),
                graphene::Rect::new(
                    unit_right,
                    unit_top,
                    x + MAGNIFIER_SIZE - unit_right,
                    MAGNIFIER_ZOOM,
                ),
                graphene::Rect::new(unit_left, y, MAGNIFIER_ZOOM, unit_top - y),
                graphene::Rect::new(
                    unit_left,
                    unit_bottom,
                    MAGNIFIER_ZOOM,
                    y + MAGNIFIER_SIZE - unit_bottom,
                ),
            ] {
                snapshot.append_color(&CROSSHAIR, &band);
            }

            // The unit itself, outlined in white inside black so it shows on any colour.
            let unit = graphene::Rect::new(unit_left, unit_top, MAGNIFIER_ZOOM, MAGNIFIER_ZOOM);
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(unit.inset_r(-1.0, -1.0), 0.0),
                &[1.0; 4],
                &[gdk::RGBA::BLACK; 4],
            );
            snapshot.append_border(
                &gsk::RoundedRect::from_rect(unit, 0.0),
                &[1.0; 4],
                &[gdk::RGBA::WHITE; 4],
            );

            snapshot.pop();
            snapshot.append_border(&rounded, &[1.0; 4], &[MAGNIFIER_BORDER; 4]);
        }

        fn bounds(&self) -> Rect {
            let obj = self.obj();
            Rect::new(0, 0, obj.width(), obj.height())
        }

        fn clamp(&self, point: Point) -> Point {
            let bounds = self.bounds();
            Point::new(
                point.x.clamp(0.0, f64::from(bounds.width)),
                point.y.clamp(0.0, f64::from(bounds.height)),
            )
        }

        pub(super) fn set_selection(&self, selection: Option<Rect>) {
            if self.selection.replace(selection) != selection {
                self.obj().queue_draw();
            }
        }

        fn begin_drag(&self, point: Point) {
            let drag = match self.obj().selection() {
                Some(selection) if selection.contains(point) => Drag::Move { origin: selection },
                _ => {
                    self.set_selection(None);
                    Drag::Create {
                        start: self.clamp(point),
                    }
                }
            };
            self.drag.set(Some(drag));
            self.obj().emit_by_name::<()>("drag-started", &[]);
        }

        fn update_drag(&self, dx: f64, dy: f64) {
            let selection = match self.drag.get() {
                None => return,
                Some(Drag::Create { start }) => {
                    // The magnifier follows the corner being placed.
                    self.set_pointer(Some(Point::new(start.x + dx, start.y + dy)));
                    // Ignore the jitter of a click, so it can't capture a speck of the screen.
                    // Once the pointer has moved this far, the selection may be any size.
                    let threshold = f64::from(drag_threshold());
                    if self.selection.get().is_none()
                        && dx.abs() <= threshold
                        && dy.abs() <= threshold
                    {
                        return;
                    }
                    let end = self.clamp(Point::new(start.x + dx, start.y + dy));
                    Rect::from_corners(start, end)
                }
                Some(Drag::Move { origin }) => {
                    origin.moved_within(dx.round() as i32, dy.round() as i32, &self.bounds())
                }
            };
            self.set_selection(Some(selection));
        }

        fn end_drag(&self) {
            if self.drag.take().is_none() {
                return;
            }
            if self
                .selection
                .get()
                .is_some_and(|selection| selection.is_empty())
            {
                self.set_selection(None);
            }
            // The pointer may have ended up over the new or moved selection.
            if let Some(pointer) = self.pointer.get() {
                self.update_cursor(pointer);
            }
            self.obj().emit_by_name::<()>("drag-finished", &[]);
        }

        fn pointer_moved(&self, point: Point) {
            self.update_cursor(point);
            self.set_pointer(Some(point));
        }

        fn set_pointer(&self, pointer: Option<Point>) {
            if self.pointer.replace(pointer) != pointer {
                self.obj().queue_draw();
            }
        }

        fn update_cursor(&self, point: Point) {
            if self.drag.get().is_some() {
                return;
            }
            let inside = self
                .obj()
                .selection()
                .is_some_and(|selection| selection.contains(point));
            if self.hovering_selection.replace(inside) != inside {
                let name = if inside { "move" } else { "crosshair" };
                self.obj().set_cursor_from_name(Some(name));
                self.obj().queue_draw();
            }
        }

        /// The selection's size in frame pixels, which is the size of the saved image.
        fn pixel_size(&self, selection: Rect) -> (u32, u32) {
            let frame = self.frame.borrow();
            let (width, height) = frame.as_ref().map_or((0, 0), |frame| {
                (frame.width() as u32, frame.height() as u32)
            });
            let pixels = selection.to_pixels(self.pixel_scale.get(), width, height);
            (pixels.width, pixels.height)
        }

        /// Draws `text` on a rounded dark background, at the position `place` returns for a label
        /// of the given width and height.
        fn draw_label(
            &self,
            snapshot: &gtk::Snapshot,
            text: &str,
            place: impl FnOnce(f32, f32) -> (f32, f32),
        ) {
            let layout = self.obj().create_pango_layout(Some(text));
            let (text_width, text_height) = layout.pixel_size();
            let label_width = text_width as f32 + 2.0 * LABEL_PADDING_X;
            let label_height = text_height as f32 + 2.0 * LABEL_PADDING_Y;
            let (x, y) = place(label_width, label_height);

            let background = gsk::RoundedRect::from_rect(
                graphene::Rect::new(x, y, label_width, label_height),
                label_height / 2.0,
            );
            snapshot.push_rounded_clip(&background);
            snapshot.append_color(&LABEL_BACKGROUND, background.bounds());
            snapshot.pop();

            snapshot.save();
            snapshot.translate(&graphene::Point::new(
                x + LABEL_PADDING_X,
                y + LABEL_PADDING_Y,
            ));
            snapshot.append_layout(&layout, &gdk::RGBA::WHITE);
            snapshot.restore();
        }
    }
}

glib::wrapper! {
    pub struct SelectionArea(ObjectSubclass<imp::SelectionArea>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl SelectionArea {
    /// A selection area showing `frame`, which has `pixel_scale` pixels per logical unit, and
    /// `hint` until the user starts a selection.
    pub fn new(frame: &gdk::Texture, pixel_scale: f64, hint: &'static str) -> Self {
        let area: Self = glib::Object::new();
        area.imp().frame.replace(Some(frame.clone()));
        area.imp().pixel_scale.set(pixel_scale);
        area.imp().hint.set(hint);
        area
    }

    /// The current selection, in logical coordinates relative to the monitor, if there is one.
    pub fn selection(&self) -> Option<Rect> {
        self.imp()
            .selection
            .get()
            .filter(|selection| !selection.is_empty())
    }

    pub fn clear_selection(&self) {
        self.imp().set_selection(None);
    }

    /// Moves the selection, keeping it on the monitor.
    pub fn nudge(&self, dx: i32, dy: i32) {
        if let Some(selection) = self.selection() {
            let bounds = Rect::new(0, 0, self.width(), self.height());
            self.imp()
                .set_selection(Some(selection.moved_within(dx, dy, &bounds)));
        }
    }

    /// Resizes the selection from its right and bottom edges, keeping it on the monitor.
    pub fn resize(&self, dw: i32, dh: i32) {
        if let Some(selection) = self.selection() {
            let bounds = Rect::new(0, 0, self.width(), self.height());
            self.imp()
                .set_selection(Some(selection.resized_within(dw, dh, &bounds)));
        }
    }

    pub fn connect_drag_started<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "drag-started",
            false,
            glib::closure_local!(move |area: &Self| f(area)),
        )
    }

    pub fn connect_drag_finished<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "drag-finished",
            false,
            glib::closure_local!(move |area: &Self| f(area)),
        )
    }

    pub fn connect_confirmed<F: Fn(&Self) + 'static>(&self, f: F) -> glib::SignalHandlerId {
        self.connect_closure(
            "confirmed",
            false,
            glib::closure_local!(move |area: &Self| f(area)),
        )
    }
}

/// How far, in logical units, the pointer must move before a press counts as a drag.
fn drag_threshold() -> i32 {
    gtk::Settings::default().map_or(DEFAULT_DRAG_THRESHOLD, |settings| {
        settings.gtk_dnd_drag_threshold()
    })
}

/// Where to put the size label for `selection`: below its bottom-left corner, or above it if
/// there's no room below, or inside it if there's no room either side. Kept within the area.
fn label_position(selection: Rect, label: (f32, f32), area: (f32, f32)) -> (f32, f32) {
    let (label_width, label_height) = label;
    let (area_width, area_height) = area;
    let below = selection.bottom() as f32 + LABEL_GAP;
    let above = selection.y as f32 - LABEL_GAP - label_height;
    let y = if below + label_height <= area_height {
        below
    } else if above >= 0.0 {
        above
    } else {
        selection.y as f32 + LABEL_GAP
    };
    let x = (selection.x as f32).clamp(0.0, (area_width - label_width).max(0.0));
    (x, y)
}

/// Where to put the magnifier for a pointer at `pointer`: below and to the right of it, or on
/// whichever side has room near the area's edges. Whole logical units, so its enlarged pixels line
/// up with the screen's.
fn magnifier_position(pointer: Point, area: (f32, f32)) -> (f32, f32) {
    let place = |at: f64, room: f32| {
        let after = at as f32 + MAGNIFIER_GAP;
        let before = at as f32 - MAGNIFIER_GAP - MAGNIFIER_SIZE;
        let start = if after + MAGNIFIER_SIZE <= room || before < 0.0 {
            after
        } else {
            before
        };
        start.clamp(0.0, (room - MAGNIFIER_SIZE).max(0.0)).round()
    };
    (place(pointer.x, area.0), place(pointer.y, area.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: (f32, f32) = (1920.0, 1080.0);
    const LABEL: (f32, f32) = (100.0, 24.0);

    #[test]
    fn magnifier_goes_below_and_right_of_the_pointer() {
        assert_eq!(
            magnifier_position(Point::new(100.4, 200.6), AREA),
            (124.0, 225.0)
        );
    }

    #[test]
    fn magnifier_moves_to_the_other_side_near_an_edge() {
        assert_eq!(
            magnifier_position(Point::new(1900.0, 1070.0), AREA),
            (1740.0, 910.0)
        );
        assert_eq!(
            magnifier_position(Point::new(1900.0, 100.0), AREA),
            (1740.0, 124.0)
        );
    }

    #[test]
    fn magnifier_stays_inside_an_area_too_small_for_either_side() {
        assert_eq!(
            magnifier_position(Point::new(100.0, 100.0), (200.0, 200.0)),
            (64.0, 64.0)
        );
    }

    #[test]
    fn label_goes_below_the_selection_when_it_fits() {
        let selection = Rect::new(100, 100, 300, 200);
        assert_eq!(label_position(selection, LABEL, AREA), (100.0, 308.0));
    }

    #[test]
    fn label_goes_above_a_selection_at_the_bottom_edge() {
        let selection = Rect::new(100, 800, 300, 280);
        assert_eq!(label_position(selection, LABEL, AREA), (100.0, 768.0));
    }

    #[test]
    fn label_goes_inside_a_full_height_selection() {
        let selection = Rect::new(0, 0, 1920, 1080);
        assert_eq!(label_position(selection, LABEL, AREA), (0.0, 8.0));
    }

    #[test]
    fn label_stays_inside_the_right_edge() {
        let selection = Rect::new(1900, 100, 20, 20);
        assert_eq!(label_position(selection, LABEL, AREA), (1820.0, 128.0));
    }
}
