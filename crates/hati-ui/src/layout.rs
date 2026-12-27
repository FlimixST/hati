//! Taffy-backed layout engine with bounded tree depth, node limits, and direct text measurement.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use hati_gfx::UiAssets;
use mani::render2d::{FontVariation, TextStyle};
use taffy::prelude::{AvailableSpace, Dimension, Size, TaffyTree};
use taffy::{FlexDirection, Overflow};

use crate::node::{InputProps, LayoutBox, NodeId, NodeKind, TextProps, UiError, UiTree};

pub const TREE_DEPTH_MAX: usize = 64;
pub const NODE_COUNT_MAX: usize = 16_384;
const TEXT_CACHE_MAX: usize = 4_096;

/// Reusable Taffy layout engine for [`UiTree`].
pub struct LayoutEngine {
    taffy: TaffyTree<NodeId>,
    taffy_ids: Vec<Option<taffy::NodeId>>,
    text_cache: HashMap<u64, (f32, f32)>,
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutEngine {
    pub fn new() -> Self {
        Self {
            taffy: TaffyTree::new(),
            taffy_ids: Vec::new(),
            text_cache: HashMap::new(),
        }
    }

    /// Computes absolute [`LayoutBox`] geometry for every reachable node in `tree`.
    ///
    /// # Errors
    /// Returns [`UiError`] when the tree is empty, exceeds [`NODE_COUNT_MAX`] or
    /// [`TREE_DEPTH_MAX`], contains an invalid node ID, or Taffy layout fails.
    pub fn compute(
        &mut self,
        tree: &mut UiTree,
        avail_w: f32,
        avail_h: f32,
        assets: &mut UiAssets,
    ) -> Result<(), UiError> {
        let root = tree.validate()?;
        self.taffy.clear();
        self.taffy_ids.clear();
        self.taffy_ids.resize(tree.nodes.len(), None);

        let root_taffy = self.build_taffy_node(
            tree,
            root,
            0,
            true,
            false,
            Size {
                width: avail_w,
                height: avail_h,
            },
        )?;

        let avail = Size {
            width: finite_available(avail_w),
            height: finite_available(avail_h),
        };

        if self.text_cache.len() > TEXT_CACHE_MAX {
            self.text_cache.clear();
        }
        let nodes = &tree.nodes;
        let text_cache = &mut self.text_cache;
        self.taffy
            .compute_layout_with_measure(
                root_taffy,
                avail,
                |known_dims, avail_space, _taffy_id, node_context, _style| {
                    let Some(&mut node_id) = node_context else {
                        return Size::ZERO;
                    };
                    let Some(node) = nodes.get(node_id.0) else {
                        return Size::ZERO;
                    };
                    measure_leaf_node(
                        node_id,
                        &node.kind,
                        known_dims,
                        avail_space,
                        assets,
                        text_cache,
                    )
                },
            )
            .map_err(|err| UiError::Layout(err.to_string()))?;

        tree.layout_boxes
            .resize(tree.nodes.len(), LayoutBox::default());
        self.write_layout_boxes(tree, root, 0.0, 0.0, 0)?;
        Ok(())
    }

    fn build_taffy_node(
        &mut self,
        tree: &UiTree,
        node_id: NodeId,
        depth: usize,
        is_root: bool,
        in_scroll_axis: bool,
        avail: Size<f32>,
    ) -> Result<taffy::NodeId, UiError> {
        if depth >= TREE_DEPTH_MAX {
            return Err(UiError::TreeTooDeep {
                depth: depth.saturating_add(1),
                max: TREE_DEPTH_MAX,
            });
        }
        let Some(node) = tree.node(node_id) else {
            return Err(UiError::InvalidNodeId(node_id));
        };

        let mut style = node.style.layout.clone();
        if in_scroll_axis {
            style.flex_shrink = 0.0;
        }
        if node.style.scroll_x && matches!(style.overflow.x, Overflow::Visible) {
            style.overflow.x = Overflow::Scroll;
        }
        if node.style.scroll_y && matches!(style.overflow.y, Overflow::Visible) {
            style.overflow.y = Overflow::Scroll;
        }
        if is_root {
            if matches!(style.size.width, Dimension::Auto)
                && avail.width.is_finite()
                && avail.width > 0.0
            {
                style.size.width = Dimension::Length(avail.width);
            }
            if matches!(style.size.height, Dimension::Auto)
                && avail.height.is_finite()
                && avail.height > 0.0
            {
                style.size.height = Dimension::Length(avail.height);
            }
        }
        let child_in_scroll_axis = match style.flex_direction {
            FlexDirection::Column | FlexDirection::ColumnReverse => node.style.scroll_y,
            FlexDirection::Row | FlexDirection::RowReverse => node.style.scroll_x,
        };

        let taffy_id = match node.kind {
            NodeKind::Text(_) | NodeKind::Input(_) => self
                .taffy
                .new_leaf_with_context(style, node_id)
                .map_err(|err| UiError::Layout(err.to_string()))?,
            _ if node.children.is_empty() => self
                .taffy
                .new_leaf(style)
                .map_err(|err| UiError::Layout(err.to_string()))?,
            _ => {
                let mut child_taffy_ids = Vec::with_capacity(node.children.len());
                for &child_id in &node.children {
                    let child_tid = self.build_taffy_node(
                        tree,
                        child_id,
                        depth.saturating_add(1),
                        false,
                        child_in_scroll_axis,
                        avail,
                    )?;
                    child_taffy_ids.push(child_tid);
                }
                self.taffy
                    .new_with_children(style, &child_taffy_ids)
                    .map_err(|err| UiError::Layout(err.to_string()))?
            }
        };

        self.taffy_ids[node_id.0] = Some(taffy_id);
        Ok(taffy_id)
    }

    fn write_layout_boxes(
        &self,
        tree: &mut UiTree,
        node_id: NodeId,
        parent_x: f32,
        parent_y: f32,
        depth: usize,
    ) -> Result<(), UiError> {
        if depth >= TREE_DEPTH_MAX {
            return Err(UiError::TreeTooDeep {
                depth: depth.saturating_add(1),
                max: TREE_DEPTH_MAX,
            });
        }
        let Some(taffy_id) = self.taffy_ids.get(node_id.0).and_then(|id| *id) else {
            return Err(UiError::InvalidNodeId(node_id));
        };
        let layout = self
            .taffy
            .layout(taffy_id)
            .map_err(|err| UiError::Layout(err.to_string()))?;

        let abs_x = parent_x + layout.location.x;
        let abs_y = parent_y + layout.location.y;
        let width = layout.size.width;
        let height = layout.size.height;
        let mut content_width = layout.content_size.width.max(width);
        let mut content_height = layout.content_size.height.max(height);

        let child_ids: Vec<NodeId> = tree
            .node(node_id)
            .map(|n| n.children.clone())
            .unwrap_or_default();

        for child_id in child_ids {
            self.write_layout_boxes(tree, child_id, abs_x, abs_y, depth.saturating_add(1))?;
            if let Some(child_box) = tree.layout(child_id) {
                content_width = content_width.max((child_box.x - abs_x) + child_box.width);
                content_height = content_height.max((child_box.y - abs_y) + child_box.height);
            }
        }

        if let Some(slot) = tree.layout_boxes.get_mut(node_id.0) {
            *slot = LayoutBox {
                x: abs_x,
                y: abs_y,
                width,
                height,
                content_width,
                content_height,
            };
        }
        Ok(())
    }
}

fn finite_available(value: f32) -> AvailableSpace {
    if value.is_finite() && value >= 0.0 {
        AvailableSpace::Definite(value)
    } else {
        AvailableSpace::MaxContent
    }
}

fn measure_leaf_node(
    _node_id: NodeId,
    kind: &NodeKind,
    known_dims: Size<Option<f32>>,
    avail_space: Size<AvailableSpace>,
    assets: &mut UiAssets,
    text_cache: &mut HashMap<u64, (f32, f32)>,
) -> Size<f32> {
    match kind {
        NodeKind::Text(props) => {
            if let (Some(w), Some(h)) = (known_dims.width, known_dims.height) {
                return Size {
                    width: w,
                    height: h,
                };
            }
            let max_width = if props.wrap {
                known_dims.width.or(match avail_space.width {
                    AvailableSpace::Definite(w) => Some(w),
                    AvailableSpace::MinContent => Some(0.0),
                    AvailableSpace::MaxContent => None,
                })
            } else {
                None
            };
            let cache_key = hash_text_measure(props, max_width);
            let (measured_w, measured_h) = if let Some(&cached) = text_cache.get(&cache_key) {
                cached
            } else {
                let style = resolve_text_style(assets, props, max_width);
                let metrics = assets.measure_text(&props.text, &style).unwrap_or_default();
                let dims = (metrics.width.ceil(), metrics.height.ceil());
                if text_cache.len() < TEXT_CACHE_MAX {
                    text_cache.insert(cache_key, dims);
                }
                dims
            };
            Size {
                width: known_dims.width.unwrap_or(measured_w),
                height: known_dims.height.unwrap_or(measured_h),
            }
        }
        NodeKind::Input(props) => {
            let style = resolve_input_text_style(assets, props);
            let sample = if props.value.is_empty() {
                props.placeholder.as_str()
            } else {
                props.value.as_str()
            };
            let metrics = assets.measure_text(sample, &style).unwrap_or_default();
            let default_h = (props.font_size.max(1.0) * 1.4).ceil();
            Size {
                width: known_dims.width.unwrap_or(metrics.width.ceil().max(120.0)),
                height: known_dims
                    .height
                    .unwrap_or(metrics.height.ceil().max(default_h)),
            }
        }
        _ => Size {
            width: known_dims.width.unwrap_or(0.0),
            height: known_dims.height.unwrap_or(0.0),
        },
    }
}

pub(crate) fn resolve_text_style(
    assets: &mut UiAssets,
    props: &TextProps,
    max_width: Option<f32>,
) -> TextStyle {
    let font_size = props.font_size.max(1.0);
    let line_height = props.line_height.unwrap_or(font_size * 1.25);
    let mut style = assets
        .resolve_text_style(props.font.as_deref(), font_size, line_height, max_width)
        .unwrap_or_else(|_| TextStyle {
            font_size,
            line_height: line_height.max(font_size),
            max_width,
            ..TextStyle::default()
        });
    if let Some(weight) = props.weight {
        style.weight = weight;
    }
    if props.italic {
        style.italic = true;
    }
    for &(tag, value) in &props.axes {
        if value.is_finite() {
            style.variations.push(FontVariation::new(tag, value));
        }
    }
    style
}

fn hash_text_measure(props: &TextProps, max_width: Option<f32>) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    props.text.hash(&mut hasher);
    props.font.hash(&mut hasher);
    props.font_size.to_bits().hash(&mut hasher);
    props.line_height.map(f32::to_bits).hash(&mut hasher);
    props.weight.hash(&mut hasher);
    props.italic.hash(&mut hasher);
    max_width.map(f32::to_bits).hash(&mut hasher);
    for &(tag, val) in &props.axes {
        tag.hash(&mut hasher);
        val.to_bits().hash(&mut hasher);
    }
    hasher.finish()
}

pub(crate) fn resolve_input_text_style(assets: &mut UiAssets, props: &InputProps) -> TextStyle {
    let font_size = props.font_size.max(1.0);
    let line_height = font_size * 1.25;
    assets
        .resolve_text_style(props.font.as_deref(), font_size, line_height, None)
        .unwrap_or_else(|_| TextStyle {
            font_size,
            line_height,
            max_width: None,
            ..TextStyle::default()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::UiNode;
    use hati_core::{Reactor, ReactorOptions};
    use taffy::prelude::{FlexDirection, Style, length};

    fn test_assets() -> (Reactor, UiAssets) {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor init in test");
        let assets = UiAssets::new(reactor.waker());
        (reactor, assets)
    }

    #[test]
    fn root_auto_stretches_and_computes_child_content_bounds() {
        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();

        let mut root_node = UiNode::container();
        root_node.style.scroll_y = true;
        root_node.style.layout = Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        };
        let root = tree.add_node(root_node).expect("add root");
        tree.set_root(root).expect("set root");

        let mut child_node = UiNode::container();
        child_node.style.layout = Style {
            flex_shrink: 0.0,
            size: Size {
                width: length(150.0_f32),
                height: length(600.0_f32),
            },
            ..Style::default()
        };
        let child = tree.add_node(child_node).expect("add child");
        tree.append_child(root, child).expect("append child");

        let mut engine = LayoutEngine::new();
        engine
            .compute(&mut tree, 400.0, 300.0, &mut assets)
            .expect("layout compute");

        let root_box = tree.layout(root).expect("root layout");
        assert!((root_box.width - 400.0).abs() < 1e-3);
        assert!((root_box.height - 300.0).abs() < 1e-3);
        assert!(root_box.content_height >= 600.0);

        let child_box = tree.layout(child).expect("child layout");
        assert!((child_box.width - 150.0).abs() < 1e-3);
        assert!((child_box.height - 600.0).abs() < 1e-3);
    }

    #[test]
    fn enforces_tree_depth_max() {
        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();
        let root = tree.add_node(UiNode::container()).expect("add root");
        tree.set_root(root).expect("set root");

        let mut parent = root;
        for _ in 0..TREE_DEPTH_MAX {
            let child = tree.add_node(UiNode::container()).expect("add child");
            tree.append_child(parent, child).expect("append child");
            parent = child;
        }

        let mut engine = LayoutEngine::new();
        let err = engine
            .compute(&mut tree, 200.0, 200.0, &mut assets)
            .expect_err("depth overflow should fail");
        assert!(matches!(err, UiError::TreeTooDeep { .. }));
    }

    #[test]
    fn measures_text_node_using_ui_assets() {
        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();

        let root = tree.add_node(UiNode::container()).expect("add root");
        tree.set_root(root).expect("set root");

        let text = tree
            .add_node(UiNode::new(NodeKind::Text(TextProps {
                text: "Hello hati".to_string(),
                font_size: 16.0,
                ..TextProps::default()
            })))
            .expect("add text");
        tree.append_child(root, text).expect("append text");

        let mut engine = LayoutEngine::new();
        engine
            .compute(&mut tree, 400.0, 200.0, &mut assets)
            .expect("layout compute");

        let text_box = tree.layout(text).expect("text layout");
        assert!(text_box.height >= 16.0);
    }

    #[test]
    fn scroll_y_children_do_not_shrink_when_overflowing() {
        let (_reactor, mut assets) = test_assets();
        let mut tree = UiTree::new();

        let mut root_node = UiNode::container();
        root_node.style.scroll_y = true;
        let root = tree.add_node(root_node).expect("add root");
        tree.set_root(root).expect("set root");

        let mut children = Vec::new();
        for _ in 0..10 {
            let mut item = UiNode::container();
            item.style.layout.size.height = length(60.0_f32);
            let id = tree.add_node(item).expect("add item");
            tree.append_child(root, id).expect("append item");
            children.push(id);
        }

        let mut engine = LayoutEngine::new();
        engine
            .compute(&mut tree, 300.0, 200.0, &mut assets)
            .expect("layout compute");

        let root_box = tree.layout(root).expect("root layout");
        assert!(root_box.content_height >= 600.0);
        for id in children {
            let item_box = tree.layout(id).expect("item layout");
            assert!((item_box.height - 60.0).abs() < 1e-3);
        }
    }
}
