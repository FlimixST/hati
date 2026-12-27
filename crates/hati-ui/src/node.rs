//! Retained UI tree arena, node kinds, event masks, and computed layout boxes.

use bitflags::bitflags;
use thiserror::Error;

use crate::layout::{NODE_COUNT_MAX, TREE_DEPTH_MAX};
use crate::style::{Color, ImageFit, NodeStyle, TextAlign};

/// Errors returned by tree construction and layout passes.
#[derive(Debug, Error)]
pub enum UiError {
    #[error("ui tree has no root node")]
    EmptyTree,
    #[error("ui node id {0:?} is out of bounds")]
    InvalidNodeId(NodeId),
    #[error("ui tree depth {depth} exceeds maximum {max}")]
    TreeTooDeep { depth: usize, max: usize },
    #[error("ui node count {count} exceeds maximum {max}")]
    TooManyNodes { count: usize, max: usize },
    #[error("layout computation failed: {0}")]
    Layout(String),
    #[error("ui asset error: {0}")]
    Asset(#[from] hati_gfx::AssetError),
}

/// Index into [`UiTree::nodes`] and [`UiTree::layout_boxes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub usize);

/// Properties for a text leaf node.
#[derive(Debug, Clone, PartialEq)]
pub struct TextProps {
    pub text: String,
    pub font: Option<String>,
    pub font_size: f32,
    pub line_height: Option<f32>,
    pub weight: Option<u16>,
    pub italic: bool,
    pub wrap: bool,
    pub color: Color,
    pub align: TextAlign,
    pub axes: Vec<([u8; 4], f32)>,
}

impl Default for TextProps {
    fn default() -> Self {
        Self {
            text: String::new(),
            font: None,
            font_size: 14.0,
            line_height: None,
            weight: None,
            italic: false,
            wrap: false,
            color: Color::WHITE,
            align: TextAlign::Left,
            axes: Vec::new(),
        }
    }
}

/// Properties for a raster image node.
#[derive(Debug, Clone, PartialEq)]
pub struct ImageProps {
    pub path: String,
    pub fit: ImageFit,
    pub tint: Color,
    pub blur_radius: f32,
    pub max_dim: Option<u32>,
}

impl Default for ImageProps {
    fn default() -> Self {
        Self {
            path: String::new(),
            fit: ImageFit::Contain,
            tint: Color::WHITE,
            blur_radius: 0.0,
            max_dim: None,
        }
    }
}

/// Properties for a vector SVG node.
#[derive(Debug, Clone, PartialEq)]
pub struct SvgProps {
    pub source: String,
    pub tint: Color,
    pub is_inline: bool,
}

impl Default for SvgProps {
    fn default() -> Self {
        Self {
            source: String::new(),
            tint: Color::WHITE,
            is_inline: false,
        }
    }
}

/// Properties for a live Wayland toplevel preview node.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewProps {
    pub toplevel_id: String,
    pub fit: ImageFit,
    pub tint: Color,
    pub blur_radius: f32,
}

impl Default for PreviewProps {
    fn default() -> Self {
        Self {
            toplevel_id: String::new(),
            fit: ImageFit::Contain,
            tint: Color::WHITE,
            blur_radius: 0.0,
        }
    }
}

/// Properties for a single-line text input node.
#[derive(Debug, Clone, PartialEq)]
pub struct InputProps {
    pub key: String,
    pub value: String,
    pub placeholder: String,
    pub font: Option<String>,
    pub font_size: f32,
    pub color: Color,
    pub placeholder_color: Color,
    pub caret_color: Color,
    pub selection_color: Color,
    pub disabled: bool,
    pub auto_focus: bool,
}

impl Default for InputProps {
    fn default() -> Self {
        Self {
            key: String::new(),
            value: String::new(),
            placeholder: String::new(),
            font: None,
            font_size: 14.0,
            color: Color::WHITE,
            placeholder_color: Color::new(0.6, 0.6, 0.6, 1.0),
            caret_color: Color::WHITE,
            selection_color: Color::new(0.25, 0.52, 0.96, 0.4),
            disabled: false,
            auto_focus: false,
        }
    }
}

/// Properties for an embedded 3D scene viewport node.
#[derive(Debug, Clone, PartialEq)]
pub struct ViewportProps {
    pub scene_id: u64,
    pub fit: ImageFit,
    pub tint: Color,
}

impl Default for ViewportProps {
    fn default() -> Self {
        Self {
            scene_id: 0,
            fit: ImageFit::Cover,
            tint: Color::WHITE,
        }
    }
}

/// Content variant for a [`UiNode`].
#[derive(Debug, Clone, PartialEq)]
pub enum NodeKind {
    Box,
    Text(TextProps),
    Image(ImageProps),
    Svg(SvgProps),
    Preview(PreviewProps),
    Viewport(ViewportProps),
    Input(InputProps),
    Canvas(u32),
}

bitflags! {
    /// Event subscriptions declared on a [`UiNode`].
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
    pub struct EventMask: u32 {
        const CLICK        = 1 << 0;
        const RIGHT_CLICK  = 1 << 1;
        const MIDDLE_CLICK = 1 << 2;
        const PRESS        = 1 << 3;
        const RELEASE      = 1 << 4;
        const HOVER        = 1 << 5;
        const DRAG         = 1 << 6;
        const SCROLL       = 1 << 7;
        const KEY          = 1 << 8;
        const CHANGE       = 1 << 9;
        const SUBMIT       = 1 << 10;
        const ESCAPE       = 1 << 11;
    }
}

/// Single node stored in [`UiTree::nodes`].
#[derive(Debug, Clone, PartialEq)]
pub struct UiNode {
    pub key: Option<String>,
    pub kind: NodeKind,
    pub style: NodeStyle,
    pub events: EventMask,
    pub callback_id: Option<u32>,
    pub children: Vec<NodeId>,
}

impl UiNode {
    pub fn new(kind: NodeKind) -> Self {
        Self {
            key: None,
            kind,
            style: NodeStyle::default(),
            events: EventMask::empty(),
            callback_id: None,
            children: Vec::new(),
        }
    }

    pub fn container() -> Self {
        Self::new(NodeKind::Box)
    }
}

/// Computed absolute layout geometry for one [`UiNode`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LayoutBox {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub content_width: f32,
    pub content_height: f32,
}

impl LayoutBox {
    #[inline]
    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px < self.x + self.width && py >= self.y && py < self.y + self.height
    }
}

/// Retained UI node arena and parallel computed layout boxes.
#[derive(Debug, Clone, Default)]
pub struct UiTree {
    pub nodes: Vec<UiNode>,
    pub root: Option<NodeId>,
    pub layout_boxes: Vec<LayoutBox>,
}

impl UiTree {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let bounded = capacity.min(NODE_COUNT_MAX);
        Self {
            nodes: Vec::with_capacity(bounded),
            root: None,
            layout_boxes: Vec::with_capacity(bounded),
        }
    }

    pub fn clear(&mut self) {
        self.nodes.clear();
        self.root = None;
        self.layout_boxes.clear();
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Appends `node` to the arena, enforcing [`NODE_COUNT_MAX`].
    ///
    /// # Errors
    /// Returns [`UiError::TooManyNodes`] when the arena is full.
    pub fn add_node(&mut self, node: UiNode) -> Result<NodeId, UiError> {
        if self.nodes.len() >= NODE_COUNT_MAX {
            return Err(UiError::TooManyNodes {
                count: self.nodes.len().saturating_add(1),
                max: NODE_COUNT_MAX,
            });
        }
        let id = NodeId(self.nodes.len());
        self.nodes.push(node);
        self.layout_boxes.push(LayoutBox::default());
        Ok(id)
    }

    /// Appends `child` to `parent`'s child list.
    ///
    /// # Errors
    /// Returns [`UiError::InvalidNodeId`] if either ID is out of bounds.
    pub fn append_child(&mut self, parent: NodeId, child: NodeId) -> Result<(), UiError> {
        if child.0 >= self.nodes.len() {
            return Err(UiError::InvalidNodeId(child));
        }
        let Some(parent_node) = self.nodes.get_mut(parent.0) else {
            return Err(UiError::InvalidNodeId(parent));
        };
        parent_node.children.push(child);
        Ok(())
    }

    /// Sets the root node of the tree.
    ///
    /// # Errors
    /// Returns [`UiError::InvalidNodeId`] if `root` is out of bounds.
    pub fn set_root(&mut self, root: NodeId) -> Result<(), UiError> {
        if root.0 >= self.nodes.len() {
            return Err(UiError::InvalidNodeId(root));
        }
        self.root = Some(root);
        Ok(())
    }

    #[inline]
    pub fn node(&self, id: NodeId) -> Option<&UiNode> {
        self.nodes.get(id.0)
    }

    #[inline]
    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut UiNode> {
        self.nodes.get_mut(id.0)
    }

    #[inline]
    pub fn layout(&self, id: NodeId) -> Option<LayoutBox> {
        self.layout_boxes.get(id.0).copied()
    }

    /// Validates tree bounds and nesting depth before layout or traversal.
    ///
    /// # Errors
    /// Returns [`UiError`] if the root is missing, any child ID is invalid, node count
    /// exceeds [`NODE_COUNT_MAX`], or depth exceeds [`TREE_DEPTH_MAX`].
    pub fn validate(&self) -> Result<NodeId, UiError> {
        let Some(root) = self.root else {
            return Err(UiError::EmptyTree);
        };
        if self.nodes.len() > NODE_COUNT_MAX {
            return Err(UiError::TooManyNodes {
                count: self.nodes.len(),
                max: NODE_COUNT_MAX,
            });
        }
        validate_subtree(self, root, 0)?;
        Ok(root)
    }
}

fn validate_subtree(tree: &UiTree, node_id: NodeId, depth: usize) -> Result<(), UiError> {
    if depth >= TREE_DEPTH_MAX {
        return Err(UiError::TreeTooDeep {
            depth: depth.saturating_add(1),
            max: TREE_DEPTH_MAX,
        });
    }
    let Some(node) = tree.node(node_id) else {
        return Err(UiError::InvalidNodeId(node_id));
    };
    for &child in &node.children {
        validate_subtree(tree, child, depth.saturating_add(1))?;
    }
    Ok(())
}
