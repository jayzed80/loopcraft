//! The app's own icon set: one SVG document per glyph, registered with the framework before the
//! first pass, and the editors' tool glyphs and tool pointers.
//!
//! Every document is line art with round ends drawn by hand in a 24-unit square (the −1..1 square
//! of the glyph's design, `12 + 12 × x`), stroked two units wide: the set is registered with that
//! stroke width, so the framework draws every glyph's lines at the one weight the theme asks for.
//! The transport's Play, Stop and Record, and the solid parts of a few others, are filled parts.
//! Unclassed parts take the ink of the control that shows the glyph.

use craft::behavior::{Cursor, CursorIcon, IconId, PaintedCursor};
use craft::ui::primitives::{AppIcons, register_app_icons};
use egui::Vec2;
use loopcraft_engine::views::Tool;

/// The app's glyphs: the transport, window, channel, editing and file glyphs, then the six the browser's
/// tree shows before its rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Play,
    Stop,
    Record,
    Playlist,
    PianoRoll,
    Rack,
    ChannelSelector,
    ChannelSelected,
    Mixer,
    Browser,
    Plus,
    Left,
    Right,
    Metronome,
    Undo,
    Redo,
    Panic,
    Draw,
    Paint,
    Delete,
    Mute,
    Slice,
    Select,
    Follow,
    Keyboard,
    StepEdit,
    Cut,
    Mic,
    Help,
    Save,
    Export,
    Info,
    Hourglass,
    Stopwatch,
    Blend,
    Loop,
    Magnet,
    Settings,
    Wave,
    File,
    Speaker,
    Folder,
    Plug,
    Up,
    Down,
    Star,
    Search,
    FolderOpen,
    FolderClosed,
    Pattern,
    Channel,
    Generator,
    Effect,
    History,
    Audio,
    Automation,
}

/// An SVG document of the set: the 24-unit square, no fill, the ink's stroke two units wide with
/// round ends and joins, around `parts`.
macro_rules! svg {
    ($($part:literal),* $(,)?) => {
        concat!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">"#,
            $($part,)*
            "</svg>"
        )
        .as_bytes()
    };
}

/// Pairs each glyph with its catalog name and its document in one place: `Icon::id` and the
/// registered documents are both made from this list, so a glyph cannot name a document it does
/// not have.
macro_rules! glyphs {
    ($($icon:ident => $name:literal [$($part:literal),* $(,)?]),* $(,)?) => {
        impl Icon {
            /// The id the framework knows this glyph by, for `IconButton`, `ToggleButton` and the
            /// other components that show an icon.
            pub fn id(self) -> IconId {
                IconId::new(match self {
                    $(Icon::$icon => $name,)*
                })
            }
        }

        /// Each glyph's name and document, in the order of [`Icon`].
        const DOCUMENTS: [(&str, &[u8]); 56] = [$(($name, svg!($($part),*)),)*];
    };
}

// A filled part says so itself: `fill="black" stroke="none"`.
glyphs! {
    Play => "loopcraft-play" [r#"<path d="M6.6 4.8 L19.2 12 L6.6 19.2 Z" fill="black" stroke="none"/>"#],
    Stop => "loopcraft-stop" [r#"<rect x="6" y="6" width="12" height="12" rx="1.5" fill="black" stroke="none"/>"#],
    // The transport's dot uses the original 55% diameter inside the square glyph.
    Record => "loopcraft-record" [r#"<circle cx="12" cy="12" r="6.6" fill="black" stroke="none"/>"#],
    // Clips laid along two tracks.
    Playlist => "loopcraft-playlist" [
        r#"<rect x="1.8" y="3.6" width="12" height="7.2" rx="1.44"/>"#,
        r#"<rect x="10.2" y="13.2" width="12" height="7.2" rx="1.44"/>"#,
    ],
    // An octave of keys.
    PianoRoll => "loopcraft-piano-roll" [
        r#"<rect x="2.4" y="3.6" width="19.2" height="16.8" rx="1.8"/>"#,
        r#"<path d="M8.76 12.6 V20.4 M15.24 12.6 V20.4"/>"#,
        r#"<rect x="7.2" y="3.6" width="3.12" height="9" rx="1" fill="black" stroke="none"/>"#,
        r#"<rect x="13.68" y="3.6" width="3.12" height="9" rx="1" fill="black" stroke="none"/>"#,
    ],
    // Channels, each with its light and its row of steps.
    Rack => "loopcraft-rack" [
        r#"<circle cx="4.56" cy="5.4" r="2.04"/><circle cx="4.56" cy="12" r="2.04"/><circle cx="4.56" cy="18.6" r="2.04"/>"#,
        r#"<path d="M9 5.4 H21.84 M9 12 H21.84 M9 18.6 H21.84"/>"#,
    ],
    // The rack's narrow selector changes from a single line to a filled bar.
    ChannelSelector => "loopcraft-channel-selector" [r#"<path d="M12 2 V22"/>"#],
    ChannelSelected => "loopcraft-channel-selected" [r#"<rect x="9" y="1" width="6" height="22" rx="1.2" fill="black" stroke="none"/>"#],
    // Three faders.
    Mixer => "loopcraft-mixer" [
        r#"<path d="M5.4 2.4 V21.6 M12 2.4 V21.6 M18.6 2.4 V21.6"/>"#,
        r#"<path d="M2.76 15 H8.04 M9.36 8.4 H14.64 M15.96 13.2 H21.24"/>"#,
    ],
    Browser => "loopcraft-browser" [r#"<path d="M1.8 4.8 H8.4 L10.56 7.44 H22.2 V20.16 H1.8 Z"/>"#],
    Plus => "loopcraft-plus" [r#"<path d="M4.8 12 H19.2 M12 4.8 V19.2"/>"#],
    Left => "loopcraft-left" [r#"<path d="M15 6 L9 12 L15 18"/>"#],
    Right => "loopcraft-right" [r#"<path d="M9 6 L15 12 L9 18"/>"#],
    Metronome => "loopcraft-metronome" [
        r#"<path d="M9 3 H15 L19.2 21 H4.8 Z"/>"#,
        r#"<path d="M12 17.04 L17.76 6"/>"#,
    ],
    // An arc over the top with the head of an arrow where it lands.
    Undo => "loopcraft-undo" [
        r#"<path d="M5.4 15 A6.6 7.2 0 0 1 18.6 15"/>"#,
        r#"<path d="M0.96 12 L5.4 15.6 L9.6 11.76"/>"#,
    ],
    Redo => "loopcraft-redo" [
        r#"<path d="M5.4 15 A6.6 7.2 0 0 1 18.6 15"/>"#,
        r#"<path d="M23.04 12 L18.6 15.6 L14.4 11.76"/>"#,
    ],
    Panic => "loopcraft-panic" [r#"<circle cx="12" cy="12" r="9"/>"#, r#"<path d="M6 6 L18 18"/>"#],
    // A pencil, point down.
    Draw => "loopcraft-draw" [
        r#"<path d="M16.8 2.4 L21.6 7.2 L9 19.8 L2.4 21.6 L4.2 15 Z"/>"#,
        r#"<path d="M4.2 15 L9 19.8"/>"#,
    ],
    // A flat paintbrush turned an eighth of a turn, bristles down and to the left: the handle, the
    // ferrule round it, the bristles.
    Paint => "loopcraft-paint" [
        r#"<path d="M19.38 2.41 L21.59 4.62 L14.8 11.41 L12.59 9.2 Z" fill="black" stroke="none"/>"#,
        r#"<path d="M9.45 6.06 L17.94 14.55 L15.56 16.92 L7.08 8.44 Z" stroke-width="1.5"/>"#,
        r#"<path d="M6.4 9.12 L14.88 17.6 L8.78 22.35 L1.65 15.22 Z" fill="black" stroke="none"/>"#,
    ],
    Delete => "loopcraft-delete" [r#"<path d="M4.8 4.8 L19.2 19.2 M4.8 19.2 L19.2 4.8"/>"#],
    // A loudspeaker, crossed out.
    Mute => "loopcraft-mute" [
        r#"<path d="M1.2 9 H6 L11.4 3.6 V20.4 L6 15 H1.2 Z"/>"#,
        r#"<path d="M15.6 8.4 L22.8 15.6 M15.6 15.6 L22.8 8.4"/>"#,
    ],
    // A clip or a note cut in two by a blade.
    Slice => "loopcraft-slice" [
        r#"<rect x="1.2" y="8.4" width="7.2" height="7.2" rx="1.2"/>"#,
        r#"<rect x="15.6" y="8.4" width="7.2" height="7.2" rx="1.2"/>"#,
        r#"<path d="M12 1.8 V22.2"/>"#,
    ],
    // The corners of a selection box.
    Select => "loopcraft-select" [
        r#"<path d="M8.64 4.2 H2.4 V10.05 M15.36 4.2 H21.6 V10.05"/>"#,
        r#"<path d="M15.36 19.8 H21.6 V13.95 M8.64 19.8 H2.4 V13.95"/>"#,
    ],
    // A playhead with an arrow running after it.
    Follow => "loopcraft-follow" [
        r#"<path d="M0.6 1.8 H9 L4.8 8.4 Z" fill="black" stroke="none"/>"#,
        r#"<path d="M4.8 8.4 V22.2 M10.8 15.6 H22.8"/>"#,
        r#"<path d="M18 10.8 L22.8 15.6 L18 20.4"/>"#,
    ],
    // The computer keyboard: a row of keys over the space bar.
    Keyboard => "loopcraft-keyboard" [
        r#"<rect x="1.2" y="4.8" width="21.6" height="14.4" rx="2.16"/>"#,
        r#"<g fill="black" stroke="none"><circle cx="6" cy="10.2" r="1.5"/><circle cx="9.96" cy="10.2" r="1.5"/><circle cx="14.04" cy="10.2" r="1.5"/><circle cx="18" cy="10.2" r="1.5"/></g>"#,
        r#"<path d="M6.96 15 H17.04"/>"#,
    ],
    // A grid of steps.
    StepEdit => "loopcraft-step-edit" [
        r#"<g fill="black" stroke="none"><circle cx="4.8" cy="4.8" r="1.5"/><circle cx="12" cy="4.8" r="1.5"/><circle cx="19.2" cy="4.8" r="1.5"/><circle cx="4.8" cy="12" r="1.5"/><circle cx="12" cy="12" r="1.5"/><circle cx="19.2" cy="12" r="1.5"/><circle cx="4.8" cy="19.2" r="1.5"/><circle cx="12" cy="19.2" r="1.5"/><circle cx="19.2" cy="19.2" r="1.5"/></g>"#,
    ],
    // Scissors.
    Cut => "loopcraft-cut" [
        r#"<circle cx="6.96" cy="18.24" r="2.88"/><circle cx="17.04" cy="18.24" r="2.88"/>"#,
        r#"<path d="M8.64 15.96 L17.4 2.4 M15.36 15.96 L6.6 2.4"/>"#,
    ],
    Mic => "loopcraft-mic" [
        r#"<rect x="8.64" y="1.8" width="6.72" height="12.6" rx="3.36"/>"#,
        r#"<path d="M18.6 10.8 A6.6 6.6 0 0 1 5.4 10.8"/>"#,
        r#"<path d="M12 17.4 V22.2 M8.16 22.2 H15.84"/>"#,
    ],
    Help => "loopcraft-help" [
        r#"<circle cx="12" cy="12" r="10.2"/>"#,
        r#"<path d="M8.64 9 L9.6 6.6 L12 5.76 L14.4 6.6 L15.36 8.76 L13.68 11.04 L12 12.24 L12 13.92"/>"#,
        r#"<circle cx="12" cy="17.04" r="1.5" fill="black" stroke="none"/>"#,
    ],
    // A disk: its shutter and its label.
    Save => "loopcraft-save" [
        r#"<path d="M2.4 2.4 H18 L21.6 6 V21.6 H2.4 Z"/>"#,
        r#"<path d="M7.2 2.4 V7.44 H15.6 V2.4"/>"#,
        r#"<circle cx="12" cy="15.6" r="2.64"/>"#,
    ],
    // A page with an arrow leaving it.
    Export => "loopcraft-export" [
        r#"<path d="M16.2 10.8 V6.6 L12 1.8 H3 V22.2 H16.2 V19.2"/>"#,
        r#"<path d="M12 1.8 V6.6 H16.2"/>"#,
        r#"<path d="M9.6 15 H23.04 M19.44 11.4 L23.04 15 L19.44 18.6"/>"#,
    ],
    Info => "loopcraft-info" [
        r#"<circle cx="12" cy="12" r="10.2"/>"#,
        r#"<path d="M12 11.4 V17.4"/>"#,
        r#"<circle cx="12" cy="7.44" r="1.5" fill="black" stroke="none"/>"#,
    ],
    Hourglass => "loopcraft-hourglass" [
        r#"<path d="M4.56 1.8 H19.44 M4.56 22.2 H19.44"/>"#,
        r#"<path d="M6.6 1.8 H17.4 L12.96 12 L17.4 22.2 H6.6 L11.04 12 Z"/>"#,
    ],
    Stopwatch => "loopcraft-stopwatch" [
        r#"<circle cx="12" cy="13.44" r="8.64"/>"#,
        r#"<path d="M12 4.8 V1.8 M9.36 1.8 H14.64 M12 13.44 L15.6 9.6"/>"#,
    ],
    // Two takes, laid over one another.
    Blend => "loopcraft-blend" [r#"<circle cx="8.4" cy="12" r="6.6"/><circle cx="15.6" cy="12" r="6.6"/>"#],
    Loop => "loopcraft-loop" [
        r#"<path d="M2.4 13.2 V7.2 H19.2 M16.2 4.2 L19.2 7.2 L16.2 10.2"/>"#,
        r#"<path d="M21.6 10.8 V16.8 H4.8 M7.8 13.8 L4.8 16.8 L7.8 19.8"/>"#,
    ],
    Magnet => "loopcraft-magnet" [
        r#"<path d="M18.6 12.6 A6.6 6.6 0 0 1 5.4 12.6"/>"#,
        r#"<path d="M5.4 12.6 V3 M18.6 12.6 V3"/>"#,
        r#"<path d="M2.64 6.96 H8.16 M15.84 6.96 H21.36"/>"#,
    ],
    // Three sliders, each with its knob.
    Settings => "loopcraft-settings" [
        r#"<path d="M1.8 5.4 H22.2 M1.8 12 H22.2 M1.8 18.6 H22.2"/>"#,
        r#"<g fill="black" stroke="none"><circle cx="16.2" cy="5.4" r="3"/><circle cx="8.4" cy="12" r="3"/><circle cx="13.8" cy="18.6" r="3"/></g>"#,
    ],
    Wave => "loopcraft-wave" [r#"<path d="M1.2 12 H6.6 L9.36 4.2 L13.2 19.8 L15.84 12 H22.8"/>"#],
    File => "loopcraft-file" [
        r#"<path d="M4.2 1.8 H14.4 L19.8 7.2 V22.2 H4.2 Z"/>"#,
        r#"<path d="M14.4 1.8 V7.2 H19.8"/>"#,
        r#"<path d="M7.8 13.8 H16.2 M7.8 17.76 H16.2"/>"#,
    ],
    Speaker => "loopcraft-speaker" [
        r#"<path d="M1.8 8.64 H6.6 L11.4 3.84 V20.16 L6.6 15.36 H1.8 Z"/>"#,
        r#"<path d="M14.61 8.12 A5.04 5.04 0 0 1 14.61 15.88"/>"#,
        r#"<path d="M17.37 4.79 A9.36 9.36 0 0 1 17.37 19.21"/>"#,
    ],
    // The same drawing as Browser: the browser's glyph is a folder.
    Folder => "loopcraft-folder" [r#"<path d="M1.8 4.8 H8.4 L10.56 7.44 H22.2 V20.16 H1.8 Z"/>"#],
    // A plug on its lead: the plugin picker.
    Plug => "loopcraft-plug" [
        r#"<rect x="6" y="9" width="12" height="7.2" rx="1.8"/>"#,
        r#"<path d="M9.36 9 V3 M14.64 9 V3 M12 16.2 V22.56"/>"#,
    ],
    Up => "loopcraft-up" [r#"<path d="M6 15 L12 9 L18 15"/>"#],
    Down => "loopcraft-down" [r#"<path d="M6.5 9 H17.5 L12 15.5 Z" fill="black" stroke="none"/>"#],
    // Five points, every other one drawn in.
    Star => "loopcraft-star" [
        r#"<path d="M12 2.16 L14.68 9.27 L22.27 9.62 L16.34 14.37 L18.35 21.7 L12 17.52 L5.65 21.7 L7.66 14.37 L1.73 9.62 L9.32 9.27 Z"/>"#,
    ],
    // A lens on its handle.
    Search => "loopcraft-search" [r#"<circle cx="10.2" cy="10.2" r="6.6"/>"#, r#"<path d="M15 15 L21.6 21.6"/>"#],
    // The browser's tree glyphs. A folder with its tab filled, its flap drawn while it is open.
    FolderOpen => "loopcraft-folder-open" [
        r#"<path d="M2 5.4 H11 V9 H2 Z" fill="black" stroke="none"/>"#,
        r#"<rect x="2.9" y="8.4" width="18.2" height="11.6" rx="1.6"/>"#,
        r#"<path d="M6 13 H18"/>"#,
    ],
    FolderClosed => "loopcraft-folder-closed" [
        r#"<path d="M2 5.4 H11 V9 H2 Z" fill="black" stroke="none"/>"#,
        r#"<rect x="2.9" y="8.4" width="18.2" height="11.6" rx="1.6"/>"#,
    ],
    // A pattern: three staggered bars of notes.
    Pattern => "loopcraft-pattern" [
        r#"<g fill="black" stroke="none"><rect x="2" y="4.2" width="13.7" height="3.4" rx=".8"/><rect x="4.6" y="10.2" width="8.6" height="3.4" rx=".8"/><rect x="6.8" y="16.2" width="17" height="3.4" rx=".8"/></g>"#,
    ],
    // A channel: a ring round its dot.
    Channel => "loopcraft-channel" [r#"<circle cx="12" cy="12" r="9"/>"#, r#"<circle cx="12" cy="12" r="3.6" fill="black" stroke="none"/>"#],
    // A generator: a box with three keys in it.
    Generator => "loopcraft-generator" [
        r#"<rect x="2" y="3" width="20" height="18" rx="3"/>"#,
        r#"<path d="M7 9 V16 M12 9 V16 M17 9 V16" stroke-width="1.5"/>"#,
    ],
    // An effect: a zigzag through the line.
    Effect => "loopcraft-effect" [r#"<path d="M1.2 12 L5.7 4.8 L10.2 19.2 L14.7 4.8 L19.2 19.2 L22.8 12"/>"#],
    // A history step: a clock face.
    History => "loopcraft-history" [r#"<circle cx="12" cy="12" r="9"/>"#, r#"<path d="M12 12 V6 M12 12 H17" stroke-width="1.5"/>"#],
    // Audio: the bars of a waveform.
    Audio => "loopcraft-audio" [r#"<path d="M2 9 V15 M7 4 V20 M12 7 V17 M17 2 V22 M22 8 V16"/>"#],
    // Automation: a rising curve between two points.
    Automation => "loopcraft-automation" [r#"<path d="M6 16.2 Q12 16.2 18 7.8"/>"#, r#"<circle cx="6" cy="16.2" r="1.9" fill="black" stroke="none"/>"#, r#"<circle cx="18" cy="7.8" r="1.9" fill="black" stroke="none"/>"#],
}

/// The set the framework draws the glyphs from, its documents stroked two units wide.
static ICONS: AppIcons = AppIcons::new("loopcraft", Some(2.0), &DOCUMENTS);

/// Registers the app's glyphs with the framework. It runs before the first pass (the hub's install
/// calls it); calling it again changes nothing.
pub fn register() {
    register_app_icons(&ICONS);
}

/// Pencil tip in the Draw SVG's 24-unit view box.
const PENCIL_TIP: Vec2 = Vec2::new(2.4, 21.6);
/// Brush hotspot along the bristle edge in the Paint SVG's 24-unit view box.
const BRUSH_EDGE: Vec2 = Vec2::new(5.16, 18.84);
/// Centre of the shared 24-unit view box for the other painted tool cursors.
const GLYPH_CENTRE: Vec2 = Vec2::new(12.0, 12.0);

/// The working point of the tool glyph. Select uses the system crosshair.
pub fn tool_cursor(tool: Tool) -> Cursor {
    let hotspot = match tool {
        Tool::Draw => PENCIL_TIP,
        Tool::Paint => BRUSH_EDGE,
        Tool::Delete | Tool::Mute | Tool::Slice => GLYPH_CENTRE,
        Tool::Select => return CursorIcon::Crosshair.into(),
    };
    PaintedCursor::tool(tool_icon(tool).id(), hotspot, None).into()
}

/// The glyph of an editor's tool: one mapping for the piano roll's and the playlist's tool bars.
pub fn tool_icon(tool: Tool) -> Icon {
    match tool {
        Tool::Draw => Icon::Draw,
        Tool::Paint => Icon::Paint,
        Tool::Delete => Icon::Delete,
        Tool::Mute => Icon::Mute,
        Tool::Slice => Icon::Slice,
        Tool::Select => Icon::Select,
    }
}
