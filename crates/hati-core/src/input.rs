/// Shared input geometry, modifier state, and cursor shapes.

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Position {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub super_key: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CursorShape {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    Wait,
    Progress,
    Crosshair,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
}

impl CursorShape {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "default" => Some(Self::Default),
            "pointer" => Some(Self::Pointer),
            "text" => Some(Self::Text),
            "move" => Some(Self::Move),
            "grab" => Some(Self::Grab),
            "grabbing" => Some(Self::Grabbing),
            "not_allowed" => Some(Self::NotAllowed),
            "wait" => Some(Self::Wait),
            "progress" => Some(Self::Progress),
            "crosshair" => Some(Self::Crosshair),
            "ew_resize" => Some(Self::EwResize),
            "ns_resize" => Some(Self::NsResize),
            "nesw_resize" => Some(Self::NeswResize),
            "nwse_resize" => Some(Self::NwseResize),
            "col_resize" => Some(Self::ColResize),
            "row_resize" => Some(Self::RowResize),
            _ => None,
        }
    }
}
