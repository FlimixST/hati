//! Rust-owned retained UI tree: Taffy layout, hit-testing, focus, scroll,
//! text editing, and direct painting into `mani::render2d::vello::Scene`.

pub mod interaction;
pub mod layout;
pub mod node;
pub mod paint;
pub mod style;
pub mod text_input;

pub use interaction::{BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, UiEvent, UiWindowState, hit_test};
pub use layout::{LayoutEngine, NODE_COUNT_MAX, TREE_DEPTH_MAX};
pub use node::{
    EventMask, ImageProps, InputProps, LayoutBox, NodeId, NodeKind, PreviewProps, SvgProps,
    TextProps, UiError, UiNode, UiTree, ViewportProps,
};
pub use paint::{
    CanvasDrawer, NoopCanvasDrawer, NoopPreviewResolver, PreviewResolver, draw_fitted_image,
    paint_tree,
};
pub use style::{
    Border, Color, CornerRadii, Gradient, GradientKind, ImageFit, NodeStyle, Shadow, TextAlign,
};
pub use text_input::{TextInputAction, TextInputState};
