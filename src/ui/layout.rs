use std::collections::HashMap;

use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};
use mani::ui::FontId;
use taffy::prelude::*;
use taffy::{Overflow, Point};

use crate::gpu::UiAssets;
use crate::runtime::vm;

const TREE_DEPTH_MAX: u32 = 64;
const TEXT_CACHE_MAX: usize = 2048;

#[derive(Clone, Copy)]
enum DimValue {
    None,
    Point(f32),
    Percent(f32),
    Auto,
}

/// Reusable Taffy flexbox layout engine with a text measurement cache.
pub struct LayoutEngine {
    tree: TaffyTree<()>,
    text_cache: HashMap<(FontId, u16, u64), (f32, f32)>,
}

impl LayoutEngine {
    pub fn new() -> Self {
        Self {
            tree: TaffyTree::new(),
            text_cache: HashMap::new(),
        }
    }

    pub fn clear_text_cache(&mut self) {
        self.text_cache.clear();
    }

    pub fn layout_tree(
        &mut self,
        assets: &mut UiAssets,
        lua: &Lua,
        root_val: Value,
        avail_w: Option<f32>,
        avail_h: Option<f32>,
    ) -> LuaResult<MultiValue> {
        let Value::Table(root_table) = root_val else {
            return vm::nil_err(lua, "expected a root node table");
        };

        self.tree.clear();
        let root_node = match self.build_node(assets, &root_table, 0) {
            Ok(node) => node,
            Err(msg) => return vm::nil_err(lua, msg),
        };

        // Match Yoga root layout behavior: a root with auto dimensions stretches to finite owner bounds.
        if let Ok(mut root_style) = self.tree.style(root_node).cloned() {
            let mut changed = false;
            if root_style.size.width == Dimension::Auto
                && let Some(w) = avail_w.filter(|v| v.is_finite())
            {
                root_style.size.width = Dimension::Length(w);
                changed = true;
            }
            if root_style.size.height == Dimension::Auto
                && let Some(h) = avail_h.filter(|v| v.is_finite())
            {
                root_style.size.height = Dimension::Length(h);
                changed = true;
            }
            if changed {
                let _ = self.tree.set_style(root_node, root_style);
            }
        }

        let available = Size {
            width: avail_w
                .filter(|v| v.is_finite())
                .map(AvailableSpace::Definite)
                .unwrap_or(AvailableSpace::MaxContent),
            height: avail_h
                .filter(|v| v.is_finite())
                .map(AvailableSpace::Definite)
                .unwrap_or(AvailableSpace::MaxContent),
        };

        if let Err(err) = self.tree.compute_layout(root_node, available) {
            return vm::nil_err(lua, format!("layout failed: {err}"));
        }

        self.write_layout(lua, &root_table, root_node, 0.0, 0.0, 0)?;
        Ok(MultiValue::from_vec(vec![Value::Boolean(true)]))
    }

    fn build_node(
        &mut self,
        assets: &mut UiAssets,
        table: &Table,
        depth: u32,
    ) -> Result<NodeId, &'static str> {
        if depth >= TREE_DEPTH_MAX {
            return Err("LayoutTreeTooDeep");
        }

        let style_table = match table.raw_get::<Value>("style") {
            Ok(Value::Table(t)) => Some(t),
            _ => None,
        };
        let style_src = style_table.as_ref().unwrap_or(table);
        let mut style = read_style(style_src);

        let is_text = matches!(
            table.raw_get::<Value>("kind"),
            Ok(Value::String(s)) if s.as_bytes().as_ref() == b"text"
        );
        if is_text {
            self.apply_text_measure(assets, &mut style, table, style_src);
        }

        let mut children = Vec::new();
        if let Ok(Value::Table(children_tbl)) = table.raw_get::<Value>("children") {
            let count = children_tbl.raw_len();
            children.reserve(count);
            for i in 1..=count {
                if let Ok(Value::Table(child_tbl)) = children_tbl.raw_get::<Value>(i) {
                    let child_id = self.build_node(assets, &child_tbl, depth + 1)?;
                    children.push(child_id);
                }
            }
        }

        self.tree
            .new_with_children(style, &children)
            .map_err(|_| "LayoutNodeAllocFailed")
    }

    fn apply_text_measure(
        &mut self,
        assets: &mut UiAssets,
        style: &mut Style,
        node_tbl: &Table,
        style_src: &Table,
    ) {
        let has_width = has_field(style_src, "width");
        let has_height = has_field(style_src, "height");
        if has_width && has_height {
            return;
        }

        let text = opt_string(node_tbl, "text").unwrap_or_default();
        let size = opt_f32(node_tbl, "font_size").unwrap_or(14.0);
        let line_height = opt_f32(node_tbl, "line_height").unwrap_or(0.0);
        let font_opt = opt_string(node_tbl, "font");

        let mut measured_w = (text.len() as f32) * size * 0.55;
        let mut measured_h = size * 1.25;

        let _ = assets.ensure_fonts();
        if let Some(font_id) = assets.resolve_font(font_opt.as_deref()) {
            let px_size = size.round().clamp(4.0, 512.0) as u16;
            let key = (font_id, px_size, fnv1a_text(text.as_bytes()));
            if let Some(&(cw, ch)) = self.text_cache.get(&key) {
                measured_w = cw;
                measured_h = ch;
            } else if let Some(fonts) = assets.fonts.as_mut() {
                let bounds = fonts.measure_text(font_id, px_size, &text);
                measured_w = bounds.width;
                measured_h = bounds.height;
                if self.text_cache.len() >= TEXT_CACHE_MAX {
                    self.text_cache.clear();
                }
                self.text_cache.insert(key, (measured_w, measured_h));
            }
        }

        if line_height > measured_h {
            measured_h = line_height;
        }
        if !has_width {
            style.size.width = length(measured_w.ceil());
        }
        if !has_height {
            style.size.height = length(measured_h.ceil());
        }
    }

    fn write_layout(
        &self,
        lua: &Lua,
        table: &Table,
        node: NodeId,
        parent_x: f32,
        parent_y: f32,
        depth: u32,
    ) -> LuaResult<()> {
        if depth >= TREE_DEPTH_MAX {
            return Ok(());
        }
        let Ok(layout) = self.tree.layout(node) else {
            return Ok(());
        };
        let rel_x = layout.location.x;
        let rel_y = layout.location.y;
        let abs_x = parent_x + rel_x;
        let abs_y = parent_y + rel_y;
        let w = layout.size.width;
        let h = layout.size.height;

        let box_tbl = lua.create_table_with_capacity(0, 6)?;
        box_tbl.raw_set("x", f64::from(abs_x))?;
        box_tbl.raw_set("y", f64::from(abs_y))?;
        box_tbl.raw_set("w", f64::from(w))?;
        box_tbl.raw_set("h", f64::from(h))?;
        box_tbl.raw_set("rx", f64::from(rel_x))?;
        box_tbl.raw_set("ry", f64::from(rel_y))?;
        table.raw_set("_box", box_tbl)?;

        if let Ok(Value::Table(children_tbl)) = table.raw_get::<Value>("children") {
            let count = children_tbl.raw_len();
            let taffy_children = self.tree.children(node).unwrap_or_default();
            let mut child_slot = 0usize;
            for i in 1..=count {
                if let Ok(Value::Table(child_tbl)) = children_tbl.raw_get::<Value>(i) {
                    if let Some(&taffy_child) = taffy_children.get(child_slot) {
                        self.write_layout(lua, &child_tbl, taffy_child, abs_x, abs_y, depth + 1)?;
                    }
                    child_slot += 1;
                }
            }
        }
        Ok(())
    }
}

impl Default for LayoutEngine {
    fn default() -> Self {
        Self::new()
    }
}

fn read_style(tbl: &Table) -> Style {
    let mut style = Style {
        flex_direction: FlexDirection::Column,
        ..Style::DEFAULT
    };

    if let Some(dir) = opt_string(tbl, "direction").or_else(|| opt_string(tbl, "flex_direction"))
        && let Some(v) = parse_flex_direction(&dir)
    {
        style.flex_direction = v;
    }
    if let Some(j) = opt_string(tbl, "justify").or_else(|| opt_string(tbl, "justify_content"))
        && let Some(v) = parse_justify(&j)
    {
        style.justify_content = Some(v);
    }
    if let Some(a) = opt_string(tbl, "align").or_else(|| opt_string(tbl, "align_items"))
        && let Some(v) = parse_align_items(&a)
    {
        style.align_items = v;
    }
    if let Some(a) = opt_string(tbl, "align_self")
        && let Some(v) = parse_align_items(&a)
    {
        style.align_self = v;
    }
    if let Some(a) = opt_string(tbl, "align_content")
        && let Some(v) = parse_align_content(&a)
    {
        style.align_content = v;
    }
    if let Some(w) = opt_string(tbl, "wrap").or_else(|| opt_string(tbl, "flex_wrap"))
        && let Some(v) = parse_wrap(&w)
    {
        style.flex_wrap = v;
    }
    if let Some(p) = opt_string(tbl, "position") {
        match p.as_str() {
            "absolute" => style.position = Position::Absolute,
            "relative" => style.position = Position::Relative,
            _ => {}
        }
    }
    if let Some(d) = opt_string(tbl, "display") {
        match d.as_str() {
            "none" => style.display = Display::None,
            "flex" => style.display = Display::Flex,
            _ => {}
        }
    }
    if let Some(ov) = opt_string(tbl, "overflow") {
        let mode = match ov.as_str() {
            "hidden" => Some(Overflow::Hidden),
            "scroll" => Some(Overflow::Scroll),
            "visible" => Some(Overflow::Visible),
            _ => None,
        };
        if let Some(m) = mode {
            style.overflow = Point { x: m, y: m };
        }
    }

    if let Some(v) = opt_f32(tbl, "flex") {
        if v > 0.0 {
            style.flex_grow = v;
            style.flex_shrink = 1.0;
            style.flex_basis = length(0.0_f32);
        } else if v == 0.0 {
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.flex_basis = auto();
        } else {
            style.flex_grow = 0.0;
            style.flex_shrink = -v;
            style.flex_basis = auto();
        }
    }
    if let Some(v) = opt_f32(tbl, "flex_grow") {
        style.flex_grow = v;
    }
    if let Some(v) = opt_f32(tbl, "flex_shrink") {
        style.flex_shrink = v;
    }
    if let Some(dim) = read_dim(tbl, "flex_basis").to_dimension() {
        style.flex_basis = dim;
    }
    if let Some(v) = opt_f32(tbl, "aspect_ratio") {
        style.aspect_ratio = Some(v);
    }

    apply_size(&mut style, tbl);
    apply_spacing(&mut style, tbl);
    apply_insets(&mut style, tbl);
    style
}

fn apply_size(style: &mut Style, tbl: &Table) {
    if let Some(v) = read_dim(tbl, "width").to_dimension() {
        style.size.width = v;
    }
    if let Some(v) = read_dim(tbl, "height").to_dimension() {
        style.size.height = v;
    }
    if let Some(v) = read_dim(tbl, "min_width").to_dimension_no_auto() {
        style.min_size.width = v;
    }
    if let Some(v) = read_dim(tbl, "min_height").to_dimension_no_auto() {
        style.min_size.height = v;
    }
    if let Some(v) = read_dim(tbl, "max_width").to_dimension_no_auto() {
        style.max_size.width = v;
    }
    if let Some(v) = read_dim(tbl, "max_height").to_dimension_no_auto() {
        style.max_size.height = v;
    }
}

fn apply_spacing(style: &mut Style, tbl: &Table) {
    if let Some(v) = read_dim(tbl, "padding").to_lp() {
        style.padding = Rect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
    }
    if let Some(v) = read_dim(tbl, "padding_x").to_lp() {
        style.padding.left = v;
        style.padding.right = v;
    }
    if let Some(v) = read_dim(tbl, "padding_y").to_lp() {
        style.padding.top = v;
        style.padding.bottom = v;
    }
    if let Some(v) = read_dim(tbl, "padding_top").to_lp() {
        style.padding.top = v;
    }
    if let Some(v) = read_dim(tbl, "padding_right").to_lp() {
        style.padding.right = v;
    }
    if let Some(v) = read_dim(tbl, "padding_bottom").to_lp() {
        style.padding.bottom = v;
    }
    if let Some(v) = read_dim(tbl, "padding_left").to_lp() {
        style.padding.left = v;
    }

    if let Some(v) = read_dim(tbl, "margin").to_lpa() {
        style.margin = Rect {
            left: v,
            right: v,
            top: v,
            bottom: v,
        };
    }
    if let Some(v) = read_dim(tbl, "margin_x").to_lpa() {
        style.margin.left = v;
        style.margin.right = v;
    }
    if let Some(v) = read_dim(tbl, "margin_y").to_lpa() {
        style.margin.top = v;
        style.margin.bottom = v;
    }
    if let Some(v) = read_dim(tbl, "margin_top").to_lpa() {
        style.margin.top = v;
    }
    if let Some(v) = read_dim(tbl, "margin_right").to_lpa() {
        style.margin.right = v;
    }
    if let Some(v) = read_dim(tbl, "margin_bottom").to_lpa() {
        style.margin.bottom = v;
    }
    if let Some(v) = read_dim(tbl, "margin_left").to_lpa() {
        style.margin.left = v;
    }

    if let Some(v) = read_dim(tbl, "gap").to_lp() {
        style.gap = Size {
            width: v,
            height: v,
        };
    }
    if let Some(v) = read_dim(tbl, "row_gap").to_lp() {
        style.gap.height = v;
    }
    if let Some(v) = read_dim(tbl, "column_gap").to_lp() {
        style.gap.width = v;
    }
}

fn apply_insets(style: &mut Style, tbl: &Table) {
    if let Some(v) = read_dim(tbl, "top").to_lpa() {
        style.inset.top = v;
    }
    if let Some(v) = read_dim(tbl, "right").to_lpa() {
        style.inset.right = v;
    }
    if let Some(v) = read_dim(tbl, "bottom").to_lpa() {
        style.inset.bottom = v;
    }
    if let Some(v) = read_dim(tbl, "left").to_lpa() {
        style.inset.left = v;
    }
}

impl DimValue {
    fn to_dimension(self) -> Option<Dimension> {
        match self {
            Self::Point(v) => Some(length(v)),
            Self::Percent(v) => Some(percent(v / 100.0)),
            Self::Auto => Some(auto()),
            Self::None => None,
        }
    }

    fn to_dimension_no_auto(self) -> Option<Dimension> {
        match self {
            Self::Point(v) => Some(length(v)),
            Self::Percent(v) => Some(percent(v / 100.0)),
            Self::Auto | Self::None => None,
        }
    }

    fn to_lp(self) -> Option<LengthPercentage> {
        match self {
            Self::Point(v) => Some(length(v)),
            Self::Percent(v) => Some(percent(v / 100.0)),
            Self::Auto | Self::None => None,
        }
    }

    fn to_lpa(self) -> Option<LengthPercentageAuto> {
        match self {
            Self::Point(v) => Some(length(v)),
            Self::Percent(v) => Some(percent(v / 100.0)),
            Self::Auto => Some(auto()),
            Self::None => None,
        }
    }
}

fn has_field(tbl: &Table, key: &str) -> bool {
    !matches!(tbl.raw_get::<Value>(key), Ok(Value::Nil) | Err(_))
}

fn opt_f32(tbl: &Table, key: &str) -> Option<f32> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) => Some(n as f32),
        Ok(Value::Integer(i)) => Some(i as f32),
        _ => None,
    }
}

fn opt_string(tbl: &Table, key: &str) -> Option<String> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::String(s)) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    }
}

fn read_dim(tbl: &Table, key: &str) -> DimValue {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) => DimValue::Point(n as f32),
        Ok(Value::Integer(i)) => DimValue::Point(i as f32),
        Ok(Value::String(s)) => {
            let Ok(text) = s.to_str() else {
                return DimValue::None;
            };
            if text == "auto" {
                return DimValue::Auto;
            }
            if let Some(num) = text.strip_suffix('%')
                && let Ok(parsed) = num.parse::<f32>()
            {
                return DimValue::Percent(parsed);
            }
            DimValue::None
        }
        _ => DimValue::None,
    }
}

fn parse_flex_direction(name: &str) -> Option<FlexDirection> {
    match name {
        "column" => Some(FlexDirection::Column),
        "column_reverse" => Some(FlexDirection::ColumnReverse),
        "row" => Some(FlexDirection::Row),
        "row_reverse" => Some(FlexDirection::RowReverse),
        _ => None,
    }
}

fn parse_justify(name: &str) -> Option<JustifyContent> {
    match name {
        "start" | "flex_start" => Some(JustifyContent::FlexStart),
        "center" => Some(JustifyContent::Center),
        "end" | "flex_end" => Some(JustifyContent::FlexEnd),
        "space_between" => Some(JustifyContent::SpaceBetween),
        "space_around" => Some(JustifyContent::SpaceAround),
        "space_evenly" => Some(JustifyContent::SpaceEvenly),
        _ => None,
    }
}

fn parse_align_items(name: &str) -> Option<Option<AlignItems>> {
    match name {
        "auto" => Some(None),
        "start" | "flex_start" => Some(Some(AlignItems::FlexStart)),
        "center" => Some(Some(AlignItems::Center)),
        "end" | "flex_end" => Some(Some(AlignItems::FlexEnd)),
        "stretch" => Some(Some(AlignItems::Stretch)),
        "baseline" => Some(Some(AlignItems::Baseline)),
        _ => None,
    }
}

fn parse_align_content(name: &str) -> Option<Option<AlignContent>> {
    match name {
        "auto" => Some(None),
        "start" | "flex_start" => Some(Some(AlignContent::FlexStart)),
        "center" => Some(Some(AlignContent::Center)),
        "end" | "flex_end" => Some(Some(AlignContent::FlexEnd)),
        "stretch" => Some(Some(AlignContent::Stretch)),
        "space_between" => Some(Some(AlignContent::SpaceBetween)),
        "space_around" => Some(Some(AlignContent::SpaceAround)),
        "space_evenly" => Some(Some(AlignContent::SpaceEvenly)),
        _ => None,
    }
}

fn parse_wrap(name: &str) -> Option<FlexWrap> {
    match name {
        "nowrap" => Some(FlexWrap::NoWrap),
        "wrap" => Some(FlexWrap::Wrap),
        "wrap_reverse" => Some(FlexWrap::WrapReverse),
        _ => None,
    }
}

fn fnv1a_text(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::{Reactor, ReactorOptions};

    #[test]
    fn layout_engine_computes_row_children_boxes() {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut assets = UiAssets::new(reactor.waker());
        let mut engine = LayoutEngine::new();
        let lua = Lua::new();

        let root: Table = lua
            .load(
                r#"
                return {
                    kind = "box",
                    style = { direction = "row", width = 200, height = 40, padding = 10, gap = 8 },
                    children = {
                        { kind = "box", style = { width = 50, height = 20 } },
                        { kind = "box", style = { flex_grow = 1, height = 20 } },
                    },
                }
                "#,
            )
            .eval()
            .expect("eval");

        let res = engine
            .layout_tree(&mut assets, &lua, Value::Table(root.clone()), Some(200.0), Some(40.0))
            .expect("layout");
        assert_eq!(res.front(), Some(&Value::Boolean(true)));

        let rbox: Table = root.get("_box").expect("root _box");
        assert_eq!(rbox.get::<f64>("w").unwrap(), 200.0);
        assert_eq!(rbox.get::<f64>("h").unwrap(), 40.0);

        let children: Table = root.get("children").unwrap();
        let c1: Table = children.get::<Table>(1).unwrap().get("_box").unwrap();
        let c2: Table = children.get::<Table>(2).unwrap().get("_box").unwrap();
        assert_eq!(c1.get::<f64>("x").unwrap(), 10.0);
        assert_eq!(c1.get::<f64>("y").unwrap(), 10.0);
        assert_eq!(c1.get::<f64>("w").unwrap(), 50.0);
        assert_eq!(c2.get::<f64>("x").unwrap(), 68.0);
        assert_eq!(c2.get::<f64>("w").unwrap(), 122.0);
    }

    #[test]
    fn flex_cards_with_flex_columns_split_row_evenly() {
        let reactor = Reactor::new(ReactorOptions {
            handle_signals: false,
        })
        .expect("reactor");
        let mut assets = UiAssets::new(reactor.waker());
        let mut engine = LayoutEngine::new();
        let lua = Lua::new();

        let root: Table = lua
            .load(
                r#"
                return {
                    kind = "box",
                    style = { direction = "row", width = 340, height = 56, gap = 4 },
                    children = {
                        {
                            kind = "box",
                            style = { direction = "row", flex = 1, height = 56, padding_left = 8, padding_right = 10, gap = 10 },
                            children = {
                                { kind = "box", style = { width = 36, height = 36 } },
                                {
                                    kind = "box",
                                    style = { flex = 1 },
                                    children = {
                                        { kind = "text", text = "0.0 mm", font_size = 13 },
                                        { kind = "text", text = "Precipitation", font_size = 11 },
                                    },
                                },
                            },
                        },
                        {
                            kind = "box",
                            style = { direction = "row", flex = 1, height = 56, padding_left = 8, padding_right = 10, gap = 10 },
                            children = {
                                { kind = "box", style = { width = 36, height = 36 } },
                                {
                                    kind = "box",
                                    style = { flex = 1 },
                                    children = {
                                        { kind = "text", text = "95%", font_size = 13 },
                                        { kind = "text", text = "Humidity", font_size = 11 },
                                    },
                                },
                            },
                        },
                    },
                }
                "#,
            )
            .eval()
            .expect("eval");

        let res = engine
            .layout_tree(&mut assets, &lua, Value::Table(root.clone()), Some(340.0), Some(56.0))
            .expect("layout");
        assert_eq!(res.front(), Some(&Value::Boolean(true)));

        let children: Table = root.get("children").unwrap();
        let c1: Table = children.get::<Table>(1).unwrap().get("_box").unwrap();
        let c2: Table = children.get::<Table>(2).unwrap().get("_box").unwrap();
        assert_eq!(c1.get::<f64>("w").unwrap(), 168.0);
        assert_eq!(c2.get::<f64>("w").unwrap(), 168.0);
    }
}
