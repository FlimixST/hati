use std::collections::HashMap;

use mani::ui::FontId;
use mlua::{Lua, MultiValue, Result as LuaResult, Table, Value};
use taffy::prelude::*;
use taffy::{Overflow, Point};

use crate::gpu::UiAssets;
use crate::gpu::assets::fnv1a_64;
use crate::runtime::vm;

const TREE_DEPTH_MAX: u32 = 64;
const NODE_COUNT_MAX: usize = 16_384;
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
        let mut node_count = 0usize;
        let root_node = match self.build_node(assets, &root_table, 0, &mut node_count) {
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
        node_count: &mut usize,
    ) -> Result<NodeId, &'static str> {
        if depth >= TREE_DEPTH_MAX {
            return Err("LayoutTreeTooDeep");
        }
        if *node_count >= NODE_COUNT_MAX {
            return Err("LayoutTooManyNodes");
        }
        *node_count += 1;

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
            children.reserve(count.min(NODE_COUNT_MAX - *node_count));
            for i in 1..=count {
                if let Ok(Value::Table(child_tbl)) = children_tbl.raw_get::<Value>(i) {
                    let child_id = self.build_node(assets, &child_tbl, depth + 1, node_count)?;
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

        let text_val = opt_lua_string(node_tbl, "text");
        let text_bytes = text_val.as_ref().map(|s| s.as_bytes());
        let text = text_bytes
            .as_ref()
            .and_then(|b| std::str::from_utf8(b.as_ref()).ok())
            .unwrap_or("");
        let size = opt_f32(node_tbl, "font_size").unwrap_or(14.0).max(0.0);
        let line_height = opt_f32(node_tbl, "line_height").unwrap_or(0.0);
        let font_val = opt_lua_string(node_tbl, "font");
        let font_bytes = font_val.as_ref().map(|s| s.as_bytes());
        let font_opt = font_bytes
            .as_ref()
            .and_then(|b| std::str::from_utf8(b.as_ref()).ok());

        let mut measured_w = (text.chars().count() as f32) * size * 0.55;
        let mut measured_h = size * 1.25;

        if let Some(font_id) = assets.resolve_font(font_opt) {
            let px_size = size.round().clamp(4.0, 512.0) as u16;
            let key = (font_id, px_size, fnv1a_64(0, text.as_bytes()));
            if let Some(&(cw, ch)) = self.text_cache.get(&key) {
                measured_w = cw;
                measured_h = ch;
            } else if let Some(fonts) = assets.fonts.as_mut() {
                let bounds = fonts.measure_text(font_id, px_size, text);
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
            let taffy_count = self.tree.child_count(node);
            let mut child_slot = 0usize;
            for i in 1..=count {
                if let Ok(Value::Table(child_tbl)) = children_tbl.raw_get::<Value>(i) {
                    if child_slot < taffy_count
                        && let Ok(taffy_child) = self.tree.child_at_index(node, child_slot)
                    {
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

    if let Some(v) = opt_str_map(tbl, "direction", parse_flex_direction) {
        style.flex_direction = v;
    }
    if let Some(v) = opt_str_map(tbl, "justify", parse_justify) {
        style.justify_content = Some(v);
    }
    if let Some(v) = opt_str_map(tbl, "align", parse_align_items) {
        style.align_items = v;
    }
    if let Some(v) = opt_str_map(tbl, "align_self", parse_align_items) {
        style.align_self = v;
    }
    if let Some(v) = opt_str_map(tbl, "align_content", parse_align_content) {
        style.align_content = v;
    }
    if let Some(v) = opt_str_map(tbl, "wrap", parse_wrap) {
        style.flex_wrap = v;
    }
    if let Some(v) = opt_str_map(tbl, "position", |p| match p {
        "absolute" => Some(Position::Absolute),
        "relative" => Some(Position::Relative),
        _ => None,
    }) {
        style.position = v;
    }
    if let Some(v) = opt_str_map(tbl, "display", |d| match d {
        "none" => Some(Display::None),
        "flex" => Some(Display::Flex),
        _ => None,
    }) {
        style.display = v;
    }
    if let Some(m) = opt_str_map(tbl, "overflow", |ov| match ov {
        "hidden" => Some(Overflow::Hidden),
        "scroll" => Some(Overflow::Scroll),
        "visible" => Some(Overflow::Visible),
        _ => None,
    }) {
        style.overflow = Point { x: m, y: m };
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
    if let Some(v) = opt_f32(tbl, "flex_grow")
        && v >= 0.0
    {
        style.flex_grow = v;
    }
    if let Some(v) = opt_f32(tbl, "flex_shrink")
        && v >= 0.0
    {
        style.flex_shrink = v;
    }
    if let Some(dim) = read_dim(tbl, "flex_basis").to_dimension() {
        style.flex_basis = dim;
    }
    if let Some(v) = opt_f32(tbl, "aspect_ratio")
        && v > 0.0
    {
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
    let v = match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) => n as f32,
        Ok(Value::Integer(i)) => i as f32,
        _ => return None,
    };
    v.is_finite().then_some(v)
}

fn opt_lua_string(tbl: &Table, key: &str) -> Option<mlua::String> {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::String(s)) => Some(s),
        _ => None,
    }
}

fn opt_str_map<T>(tbl: &Table, key: &str, f: impl FnOnce(&str) -> Option<T>) -> Option<T> {
    let s = opt_lua_string(tbl, key)?;
    let bytes = s.as_bytes();
    let text = std::str::from_utf8(bytes.as_ref()).ok()?;
    f(text)
}

fn read_dim(tbl: &Table, key: &str) -> DimValue {
    match tbl.raw_get::<Value>(key) {
        Ok(Value::Number(n)) => {
            let v = n as f32;
            if v.is_finite() {
                DimValue::Point(v)
            } else {
                DimValue::None
            }
        }
        Ok(Value::Integer(i)) => DimValue::Point(i as f32),
        Ok(Value::String(s)) => {
            let bytes = s.as_bytes();
            let Ok(text) = std::str::from_utf8(bytes.as_ref()) else {
                return DimValue::None;
            };
            if text == "auto" {
                return DimValue::Auto;
            }
            if let Some(num) = text.strip_suffix('%')
                && let Ok(parsed) = num.parse::<f32>()
                && parsed.is_finite()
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
        "start" => Some(JustifyContent::FlexStart),
        "center" => Some(JustifyContent::Center),
        "end" => Some(JustifyContent::FlexEnd),
        "space_between" => Some(JustifyContent::SpaceBetween),
        "space_around" => Some(JustifyContent::SpaceAround),
        "space_evenly" => Some(JustifyContent::SpaceEvenly),
        _ => None,
    }
}

fn parse_align_items(name: &str) -> Option<Option<AlignItems>> {
    match name {
        "auto" => Some(None),
        "start" => Some(Some(AlignItems::FlexStart)),
        "center" => Some(Some(AlignItems::Center)),
        "end" => Some(Some(AlignItems::FlexEnd)),
        "stretch" => Some(Some(AlignItems::Stretch)),
        "baseline" => Some(Some(AlignItems::Baseline)),
        _ => None,
    }
}

fn parse_align_content(name: &str) -> Option<Option<AlignContent>> {
    match name {
        "auto" => Some(None),
        "start" => Some(Some(AlignContent::FlexStart)),
        "center" => Some(Some(AlignContent::Center)),
        "end" => Some(Some(AlignContent::FlexEnd)),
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

#[cfg(test)]
mod tests {
    #[test]
    fn flex_cards_share_space_after_padding_and_gap() {
        let mut rt = crate::runtime::test_runtime();
        rt.load_and_run_buffer(
            r#"
            local ui = require("@hati/ui")
            local function card(value, label)
                return ui.row({flex=1, padding_x=8, gap=10}, {
                    ui.box({width=36, height=36}),
                    ui.column({flex=1}, {ui.text(value), ui.text(label)}),
                })
            end
            local win = ui.window({width=360, height=76}, function()
                return ui.row({padding=10, gap=4}, {
                    card("0.0 mm", "Precipitation"), card("95%", "Humidity"),
                })
            end)
            local cards = win._tree.children
            assert(cards[1]._box.x == 10 and cards[2]._box.x == 182)
            assert(cards[1]._box.w == 168 and cards[2]._box.w == 168)
            "#,
            "=flex cards",
        )
        .unwrap();
    }

    #[test]
    fn layout_rejects_f32_overflow_nonpositive_aspect_and_dag_blowup() {
        let mut rt = crate::runtime::test_runtime();
        let native =
            crate::ui::WindowManager::create_native_table(std::rc::Rc::clone(&rt.windows), &rt.lua)
                .expect("native table");
        rt.lua.globals().set("native", native).expect("set native");

        rt.load_and_run_buffer(
            r#"
            local root = {
                width = 200,
                height = 100,
                children = {
                    { width = 1e308, height = 20, flex_grow = 1e308, aspect_ratio = 0 },
                    { width = 40, height = 20, aspect_ratio = -2 },
                },
            }
            local ok, err = native.layout(root, 200, 100)
            assert(ok == true, tostring(err))
            local b1 = root.children[1]._box
            local b2 = root.children[2]._box
            assert(b1.w == b1.w and b1.w < math.huge)
            assert(b2.w == 40 and b2.h == 20)

            -- Binary DAG of depth 20 expands to 2^20 nodes and must trip NODE_COUNT_MAX.
            local leaf = { width = 1, height = 1 }
            local cur = leaf
            for _ = 1, 20 do
                cur = { children = { cur, cur } }
            end
            local dag_ok, dag_err = native.layout(cur, 200, 100)
            assert(dag_ok == nil and dag_err == "LayoutTooManyNodes", tostring(dag_err))
            "#,
            "=layout bounds",
        )
        .unwrap();
    }
}
