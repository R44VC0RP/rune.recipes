//! The apps' icons, drawn for this page: line drawings on one 24-unit grid, with 1.5-unit strokes,
//! round caps and joins, 2-unit corners and solid dots, in the page's ink. A recipe names its
//! drawing (`icon = "waveform"`); an app without one gets the plain window (`Icon::App`).
//! `page.py` (`ICONS`) draws the same geometry as inline SVG for the static page, and
//! `web/index.html` moves it the same way: keep the three in step.
//!
//! Each has one idea it plays while its entry is hot (hovered, or holding keyboard focus): the
//! waveform's bars move, the frame closes in on the record dot, the branch draws itself again,
//! the light comes on, the gimbal tilts its camera. They spring there and back on the kit's
//! motion tokens and then rest: nothing moves, and nothing draws, while the page is idle. Under
//! Reduce Motion they land at once.

use rune::tok::motion;
use rune::{Color, El, LineCap, Path, Shape, Transition, canvas, el};

/// The grid the drawings are on, and their stroke on it.
const GRID: f32 = 24.0;
const STROKE: f32 = 1.5;
/// A quarter circle as a cubic Bézier: its control points sit this far along each tangent,
/// per unit of radius.
const ARC: f32 = 0.5523;

/// Each drawing, by the name a recipe gives it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    /// Howl: an audio recorder with a waveform editor.
    Waveform,
    /// Clip: a screen recorder that records, trims and copies.
    Record,
    /// Graft: a Git client.
    Branch,
    /// Glam: control for film lights.
    Light,
    /// Ronin: control for a camera gimbal.
    Gimbal,
    /// Any other app: a window.
    App,
}

impl Icon {
    pub const ALL: [Icon; 6] = [Icon::Waveform, Icon::Record, Icon::Branch, Icon::Light, Icon::Gimbal, Icon::App];

    /// The drawing a recipe names (`catalog.py` checks the name), or the window.
    pub fn named(name: Option<&str>) -> Icon {
        match name {
            Some("waveform") => Icon::Waveform,
            Some("record") => Icon::Record,
            Some("branch") => Icon::Branch,
            Some("light") => Icon::Light,
            Some("gimbal") => Icon::Gimbal,
            _ => Icon::App,
        }
    }
}

/// `which`, `side` points across in `ink`, keyed `key`; in its hot pose while `hot`. `play`
/// counts its entry's turns hot: the branch draws itself again on each.
pub fn icon(which: Icon, key: &str, side: f32, ink: Color, hot: bool, play: u32) -> El {
    let d = Draw { key, side, ink };
    let parts = match which {
        Icon::Waveform => d.waveform(hot),
        Icon::Record => d.record(hot),
        Icon::Branch => d.branch(play),
        Icon::Light => d.light(hot),
        Icon::Gimbal => d.gimbal(hot),
        Icon::App => d.app(hot),
    };
    // Its app's name is beside it.
    parts.into_iter().fold(el().key(key).size(side, side).a11y_hidden(), El::child)
}

struct Draw<'a> {
    key: &'a str,
    side: f32,
    ink: Color,
}

impl Draw<'_> {
    /// Points per grid unit.
    fn k(&self) -> f32 {
        self.side / GRID
    }

    /// A layer as big as the icon, painting `shape` (in grid units); the moving parts are layers
    /// of their own.
    fn layer(&self, name: &str, shape: Shape) -> El {
        canvas(shape.view_box(GRID, GRID)).key(format!("{}-{name}", self.key)).absolute(0.0, 0.0).size(self.side, self.side)
    }

    fn line(&self, shape: Shape, path: &Path) -> Shape {
        shape.stroke_path(path, STROKE * self.k(), LineCap::Round, self.ink)
    }

    fn dot(&self, shape: Shape, c: [f32; 2], r: f32) -> Shape {
        shape.fill_path(&circle(c, r), self.ink)
    }

    /// Five bars about the middle line, their heights moving on to another moment of the take.
    fn waveform(&self, hot: bool) -> Vec<El> {
        const X: [f32; 5] = [4.0, 8.0, 12.0, 16.0, 20.0];
        const REST: [f32; 5] = [2.0, 5.0, 8.0, 4.0, 1.5];
        const HOT: [f32; 5] = [4.5, 2.0, 5.5, 8.0, 3.0];
        let k = self.k();
        let w = STROKE * k;
        (0..5)
            .map(|i| {
                // Half the bar's length between its caps' centres.
                let h = if hot { HOT[i] } else { REST[i] };
                el().key(format!("{}-bar{i}", self.key))
                    .absolute((X[i] - STROKE / 2.0) * k, (12.0 - h - STROKE / 2.0) * k)
                    .size(w, (2.0 * h + STROKE) * k)
                    .radius(w / 2.0)
                    .fill(self.ink)
                    .motion(motion::POP.with_duration(0.24 + 0.03 * i as f32))
            })
            .collect()
    }

    /// A screen region's corners around the record dot: they close in (the trim) and the dot
    /// swells.
    fn record(&self, hot: bool) -> Vec<El> {
        let corners = [
            ("tl", [3.0, 9.5], [3.0, 5.0], [7.5, 5.0], [1.0, 1.0]),
            ("tr", [16.5, 5.0], [21.0, 5.0], [21.0, 9.5], [-1.0, 1.0]),
            ("br", [21.0, 14.5], [21.0, 19.0], [16.5, 19.0], [-1.0, -1.0]),
            ("bl", [7.5, 19.0], [3.0, 19.0], [3.0, 14.5], [1.0, -1.0]),
        ];
        let step = if hot { 1.5 * self.k() } else { 0.0 };
        let mut parts: Vec<El> = corners
            .into_iter()
            .map(|(name, from, at, to, dir)| {
                self.layer(name, self.line(Shape::new(), &corner(from, at, to))).offset(dir[0] * step, dir[1] * step).offset_motion(motion::POP)
            })
            .collect();
        parts.push(self.layer("dot", self.dot(Shape::new(), [12.0, 12.0], 3.0)).scale(if hot { 1.2 } else { 1.0 }).scale_motion(motion::POP));
        parts
    }

    /// A line of commits with a branch off it, which draws itself out again from the line, its
    /// commit landing as it arrives.
    fn branch(&self, play: u32) -> Vec<El> {
        let trunk = Path::new().move_to([7.0, 5.0]).line_to([7.0, 19.0]);
        let base = self.dot(self.dot(self.line(Shape::new(), &trunk), [7.0, 5.0], 2.0), [7.0, 19.0], 2.0);
        let arm = Path::new().move_to([7.0, 15.0]).cubic_to([7.0, 10.5], [17.0, 12.0], [17.0, 7.0]);
        let shoot = self.dot(self.line(Shape::new(), &arm), [17.0, 7.0], 2.0);
        // A new key each turn: the last one goes at once and this one draws on.
        let draw = Transition::asymmetric(Transition::draw().springs(motion::pair::GLIDE), Transition::none());
        vec![self.layer("trunk", base), self.layer(&format!("shoot{play}"), shoot).transition(draw)]
    }

    /// A spotlight on a stand, its head flared to the lens, its rays out of the front: they
    /// throw further as it comes up.
    fn light(&self, hot: bool) -> Vec<El> {
        let head = Path::new().move_to([4.0, 8.0]).line_to([12.0, 5.5]).line_to([12.0, 14.5]).line_to([4.0, 12.0]).close();
        let stand = Path::new().move_to([8.0, 13.25]).line_to([8.0, 21.0]);
        let foot = Path::new().move_to([5.0, 21.0]).line_to([11.0, 21.0]);
        let mut parts = vec![self.layer("lamp", self.line(self.line(self.line(Shape::new(), &head), &stand), &foot))];
        for (n, (from, to)) in [([15.0, 6.5], [18.5, 4.0]), ([15.5, 10.0], [20.0, 10.0]), ([15.0, 13.5], [18.5, 16.0])].into_iter().enumerate() {
            let ray = self.line(Shape::new(), &Path::new().move_to(from).line_to(to));
            // Out along itself.
            let (dx, dy) = (to[0] - from[0], to[1] - from[1]);
            let go = if hot { 1.5 * self.k() / (dx * dx + dy * dy).sqrt() } else { 0.0 };
            parts.push(self.layer(&format!("ray{n}"), ray).offset(dx * go, dy * go).offset_motion(motion::POP.with_duration(0.25 + 0.03 * n as f32)));
        }
        parts
    }

    /// A camera held in a gimbal's yoke over its grip: the camera turns about its lens.
    fn gimbal(&self, hot: bool) -> Vec<El> {
        let yoke = corner([4.0, 7.5], [4.0, 14.0], [12.0, 14.0]);
        let yoke2 = corner([12.0, 14.0], [20.0, 14.0], [20.0, 7.5]);
        let grip = Path::new().move_to([12.0, 14.0]).line_to([12.0, 21.0]);
        let mut base = Shape::new();
        for path in [yoke, yoke2, grip] {
            base = self.line(base, &path);
        }
        let camera = self.line(self.line(Shape::new(), &rounded([6.0, 3.5], [18.0, 11.5], 2.0)), &circle([12.0, 7.5], 2.0));
        let camera = self.layer("camera", camera)
            .origin(12.0 / GRID, 7.5 / GRID)
            .rotate(if hot { -12f32.to_radians() } else { 0.0 })
            .rotate_motion(motion::MORPH);
        vec![self.layer("yoke", base), camera]
    }

    /// A window with its title bar: it lifts a little.
    fn app(&self, hot: bool) -> Vec<El> {
        let bar = Path::new().move_to([3.0, 8.5]).line_to([21.0, 8.5]);
        let window = self.line(self.line(Shape::new(), &rounded([3.0, 4.0], [21.0, 20.0], 2.0)), &bar);
        vec![self.layer("window", window).offset(0.0, if hot { -1.5 * self.k() } else { 0.0 }).offset_motion(motion::POP)]
    }
}

/// A circle as four cubic arcs.
fn circle([x, y]: [f32; 2], r: f32) -> Path {
    let k = ARC * r;
    Path::new()
        .move_to([x + r, y])
        .cubic_to([x + r, y + k], [x + k, y + r], [x, y + r])
        .cubic_to([x - k, y + r], [x - r, y + k], [x - r, y])
        .cubic_to([x - r, y - k], [x - k, y - r], [x, y - r])
        .cubic_to([x + k, y - r], [x + r, y - k], [x + r, y])
        .close()
}

/// The rectangle from `a` to `b` with corners of radius `r`.
fn rounded([x0, y0]: [f32; 2], [x1, y1]: [f32; 2], r: f32) -> Path {
    let k = ARC * r;
    Path::new()
        .move_to([x0 + r, y0])
        .line_to([x1 - r, y0])
        .cubic_to([x1 - r + k, y0], [x1, y0 + r - k], [x1, y0 + r])
        .line_to([x1, y1 - r])
        .cubic_to([x1, y1 - r + k], [x1 - r + k, y1], [x1 - r, y1])
        .line_to([x0 + r, y1])
        .cubic_to([x0 + r - k, y1], [x0, y1 - r + k], [x0, y1 - r])
        .line_to([x0, y0 + r])
        .cubic_to([x0, y0 + r - k], [x0 + r - k, y0], [x0 + r, y0])
        .close()
}

/// The line from `from` to `to` through the corner `at`, the corner rounded to the grid's radius.
fn corner(from: [f32; 2], at: [f32; 2], to: [f32; 2]) -> Path {
    const R: f32 = 2.0;
    let toward = |q: [f32; 2], d: f32| {
        let (dx, dy) = (q[0] - at[0], q[1] - at[1]);
        let l = (dx * dx + dy * dy).sqrt();
        [at[0] + dx / l * d, at[1] + dy / l * d]
    };
    let ease = R - ARC * R;
    Path::new().move_to(from).line_to(toward(from, R)).cubic_to(toward(from, ease), toward(to, ease), toward(to, R)).line_to(to)
}