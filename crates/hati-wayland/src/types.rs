//! Shared Wayland window, output, capture, hotkey, and WM data types.

pub use hati_core::{CursorShape, Modifiers, Position, WindowId};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Layer {
    Background,
    Bottom,
    #[default]
    Top,
    Overlay,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Anchors {
    pub top: bool,
    pub bottom: bool,
    pub left: bool,
    pub right: bool,
}

impl Anchors {
    pub const TOP_BAR: Self = Self {
        top: true,
        bottom: false,
        left: true,
        right: true,
    };
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Margins {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Keyboard {
    #[default]
    None,
    OnDemand,
    Exclusive,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InputMode {
    #[default]
    Full,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowKind {
    #[default]
    Layer,
    Popup,
    Toplevel,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AnchorRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PopupAlign {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PopupPlacement {
    pub anchor: AnchorRect,
    pub serial: u32,
    pub alignment: PopupAlign,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOptions {
    pub kind: WindowKind,
    pub layer: Layer,
    pub anchor: Anchors,
    pub margins: Margins,
    pub width: u32,
    pub height: u32,
    pub min_width: i32,
    pub min_height: i32,
    pub max_width: i32,
    pub max_height: i32,
    pub exclusive_zone: i32,
    pub keyboard: Keyboard,
    pub input: InputMode,
    pub input_region: Option<Vec<InputRect>>,
    pub namespace: String,
    pub title: String,
    pub app_id: String,
    pub output: Option<String>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            kind: WindowKind::Layer,
            layer: Layer::Top,
            anchor: Anchors::TOP_BAR,
            margins: Margins::default(),
            width: 0,
            height: 0,
            min_width: 0,
            min_height: 0,
            max_width: 0,
            max_height: 0,
            exclusive_zone: 0,
            keyboard: Keyboard::None,
            input: InputMode::Full,
            input_region: None,
            namespace: "hati".to_string(),
            title: "Hati".to_string(),
            app_id: "hati".to_string(),
            output: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputInfo {
    pub name: String,
    pub model: String,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale_num: u32,
}

#[derive(Debug, Clone)]
pub struct CapturedImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Event emitted by a Wayland window toward the UI and application layers.
#[derive(Debug, Clone)]
pub enum WindowEvent {
    Button {
        window_id: WindowId,
        button: u32,
        down: bool,
        position: Position,
    },
    Motion {
        window_id: WindowId,
        position: Option<Position>,
    },
    Scroll {
        window_id: WindowId,
        position: Position,
        dy: f64,
        dx: f64,
    },
    Key {
        window_id: WindowId,
        name: String,
        text: String,
        mods: Modifiers,
    },
    KeyboardLeave {
        window_id: WindowId,
    },
    Resize {
        window_id: WindowId,
        width: i32,
        height: i32,
    },
    Scale {
        window_id: WindowId,
        scale_num: u32,
    },
    PopupDone {
        window_id: WindowId,
    },
    Closed {
        window_id: WindowId,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEventKind {
    Pressed,
    Released,
    Bound,
    Denied,
    Revoked,
}

impl HotkeyEventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pressed => "pressed",
            Self::Released => "released",
            Self::Bound => "bound",
            Self::Denied => "denied",
            Self::Revoked => "revoked",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyEvent {
    pub id: u32,
    pub kind: HotkeyEventKind,
    pub reason: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmWorkspace {
    pub id: String,
    pub name: String,
    pub output: String,
    pub active: bool,
    pub urgent: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WmWindow {
    pub id: String,
    pub app_id: String,
    pub title: String,
    pub output: String,
    pub activated: bool,
    pub fullscreen: bool,
}

#[derive(Debug, Clone, Default)]
pub struct WmSnapshot {
    pub workspaces: Vec<WmWorkspace>,
    pub windows: Vec<WmWindow>,
    pub outputs: Vec<OutputInfo>,
}
