//! Paint/Drawing application for OASIS OS.
//!
//! A pixel-art drawing app with multi-layer canvas, multiple drawing
//! tools (pencil, line, rectangle, circle, eraser, flood fill, colour
//! picker), a 16-color palette, undo/redo, grid overlay, and BMP save /
//! open.
//! The canvas is rendered scaled up to fit the content area; the menu
//! bar, info strip, canvas and palette positions all come from
//! `layout::PaintLayout`, which both drawing and hit-testing use.
//!
//! Pointer input: freehand tools paint while the button is held; shape
//! tools are dragged from start to end, or take two clicks. Gamepad:
//! Confirm puts the pen down / sets a shape's ends, Select opens the menus.
//!
//! Leaving a picture with unsaved changes (New, Open, Exit, the window's
//! close button) asks to save it first (`prompt`).

pub mod canvas;
mod file_ops;
pub mod io;
pub(crate) mod layout;
pub mod palette;
mod prompt;
mod render;
pub mod tools;

use oasis_app_core::unsaved_prompt::UnsavedChoice;
use oasis_app_core::{App, AppAction, ContentState};
use oasis_i18n::{Locale, get_locale, tr};
use oasis_skin::ActiveTheme;
use oasis_types::backend::{Color, SdiBackend};
use oasis_types::input::{Button, Key, Modifiers};
use oasis_ui::menu_bar::{Menu, MenuBar, MenuEntry, MenuHit, MenuKey};
use oasis_vfs::Vfs;

pub use canvas::{Canvas, Layer, UndoEntry};
pub use io::{PICTURES_DIR, decode_bmp};
pub use palette::palette;
pub use tools::{
    Tool, draw_brush, draw_circle, draw_filled_circle, draw_filled_rect, draw_line, draw_pixel,
    draw_rect, flood_fill,
};

use canvas::{CANVAS_H, CANVAS_W, MAX_UNDO, encode_bmp};
use layout::PaintLayout;
use palette::PALETTE_NAMES;
use prompt::Leave;

// ---------------------------------------------------------------
// PaintApp
// ---------------------------------------------------------------

/// File work that needs the VFS, queued by handlers that don't get one
/// (clicks) or need mutable access (saving). Drained by
/// `App::apply_vfs_ops`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PaintIo {
    /// Save to the current file, or a new unique file if untitled.
    Save,
    /// Save to a new unique file.
    SaveAs,
}

/// File > Open picker state.
#[derive(Debug, Clone, Default)]
struct Picker {
    /// BMP paths found in [`PICTURES_DIR`]; `None` until listed.
    files: Option<Vec<String>>,
    /// Selected index into `files`.
    selected: usize,
    /// First visible row.
    scroll: usize,
    /// Path chosen by a click, loaded as soon as a VFS is available.
    load: Option<String>,
}

/// The Paint/Drawing application.
#[derive(Debug)]
pub struct PaintApp {
    content: ContentState,
    /// Content-area size recorded by the last `App::layout` (click
    /// hit-testing).
    content_size: (u32, u32),
    /// Canvas scroll in screen pixels when it is bigger than its view
    /// (kept by `App::layout` so the drawing cursor stays visible).
    pan: (u32, u32),
    canvas: Canvas,
    tool: Tool,
    color: Color,
    palette_index: usize,
    brush_size: u32,
    cursor_x: i32,
    cursor_y: i32,
    drawing: bool,
    drag_start: Option<(i32, i32)>,
    /// Canvas position (possibly off the canvas) the pointer last painted
    /// at while the button is held on a freehand stroke.
    stroke_at: Option<(i32, i32)>,
    /// The held press started a shape: releasing elsewhere finishes it.
    dragging_shape: bool,
    /// Tool to return to after picking a colour.
    tool_before_pick: Tool,
    undo_stack: Vec<UndoEntry>,
    redo_stack: Vec<UndoEntry>,
    show_grid: bool,
    display_lines: Vec<String>,
    /// Top menu bar (File / Edit / Tool / Brush / Layer / View).
    menu: MenuBar,
    /// The language the menus are in.
    menu_locale: Locale,
    /// File the canvas was loaded from / last saved to.
    file_path: Option<String>,
    /// Unsaved changes since the last new / open / save.
    modified: bool,
    /// One-line feedback (save result, errors).
    status: Option<String>,
    /// Queued save work (needs `&mut dyn Vfs`).
    pending_io: Vec<PaintIo>,
    /// What waits for the unsaved-changes prompt (or its save).
    leaving: Option<Leave>,
    /// The unsaved-changes prompt is on screen.
    prompt_open: bool,
    /// Saved after the prompt: the host may close the app.
    close_requested: bool,
    /// Open picker, when File > Open is active.
    picker: Option<Picker>,
    /// Visible picker rows of the last `App::layout` (for keyboard and
    /// wheel scrolling).
    picker_rows: usize,
}

/// "New W x H" menu entry.
fn new_sized(w: u32, h: u32) -> MenuEntry {
    let label = tr!("paint.new_size", w = &w.to_string(), h = &h.to_string());
    MenuEntry::action(label, format!("file.new.{w}x{h}"))
}

/// Build the Paint menu bar.
fn default_menu_bar() -> MenuBar {
    let tools = Tool::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| MenuEntry::action(t.name(), format!("tool.{i}")))
        .collect();
    let mut brush: Vec<MenuEntry> = (1..=5)
        .map(|n| MenuEntry::action(tr!("paint.size", n = n), format!("brush.size.{n}")))
        .collect();
    brush.push(MenuEntry::Separator);
    brush.push(
        MenuEntry::action(tr!("paint.next_colour"), "brush.color.next").with_shortcut("\u{25a1}"),
    );
    brush.push(MenuEntry::action(
        tr!("paint.prev_colour"),
        "brush.color.prev",
    ));
    MenuBar::new(vec![
        Menu::new(
            tr!("menu.file"),
            vec![
                MenuEntry::action(tr!("ui.new"), "file.new").with_shortcut("Ctrl+N"),
                new_sized(64, 48),
                new_sized(128, 96),
                new_sized(256, 192),
                MenuEntry::Separator,
                MenuEntry::action(format!("{}...", tr!("ui.open")), "file.open")
                    .with_shortcut("Ctrl+O"),
                MenuEntry::action(tr!("ui.save"), "file.save").with_shortcut("Ctrl+S"),
                MenuEntry::action(tr!("ui.save_as"), "file.save_as").with_shortcut("Ctrl+Sh+S"),
                MenuEntry::Separator,
                MenuEntry::action(tr!("ui.exit"), "file.exit").with_shortcut("Esc"),
            ],
        ),
        Menu::new(
            tr!("menu.edit"),
            vec![
                MenuEntry::action(tr!("ui.undo"), "edit.undo").with_shortcut("Ctrl+Z"),
                MenuEntry::action(tr!("ui.redo"), "edit.redo").with_shortcut("Ctrl+Y"),
                MenuEntry::Separator,
                MenuEntry::action(tr!("paint.clear_layer"), "edit.clear"),
            ],
        ),
        Menu::new(tr!("paint.tool"), tools),
        Menu::new(tr!("paint.brush"), brush),
        Menu::new(
            tr!("paint.layer"),
            vec![
                MenuEntry::action(tr!("paint.add_layer"), "layer.add"),
                MenuEntry::action(tr!("paint.next_layer"), "layer.next"),
                MenuEntry::action(tr!("paint.toggle_layer"), "layer.toggle"),
            ],
        ),
        Menu::new(
            tr!("menu.view"),
            vec![MenuEntry::action(tr!("paint.grid"), "view.grid").with_shortcut("G")],
        ),
    ])
}

impl PaintApp {
    /// Create a new Paint application.
    pub fn new(path: &str) -> Self {
        let pal = palette();
        let mut app = Self {
            content: ContentState::new("Paint", path),
            content_size: (0, 0),
            pan: (0, 0),
            canvas: Canvas::new(CANVAS_W, CANVAS_H),
            tool: Tool::Pencil,
            color: pal[0],
            palette_index: 0,
            brush_size: 1,
            cursor_x: (CANVAS_W / 2) as i32,
            cursor_y: (CANVAS_H / 2) as i32,
            drawing: false,
            drag_start: None,
            stroke_at: None,
            dragging_shape: false,
            tool_before_pick: Tool::Pencil,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            show_grid: false,
            display_lines: Vec::new(),
            menu: default_menu_bar(),
            menu_locale: get_locale(),
            file_path: None,
            modified: false,
            status: None,
            pending_io: Vec::new(),
            leaving: None,
            prompt_open: false,
            close_requested: false,
            picker: None,
            picker_rows: 8,
        };
        app.rebuild_display_lines();
        app
    }

    /// Paint with the BMP at `file` loaded (an empty canvas and an error
    /// message if it cannot be read).
    pub fn open(path: &str, file: &str, vfs: &dyn Vfs) -> Self {
        let mut app = Self::new(path);
        app.load(vfs, file);
        app
    }

    /// Push an undo snapshot for the current active layer.
    fn push_undo(&mut self) {
        if let Some(snapshot) = self.canvas.snapshot_active() {
            self.undo_stack.push(UndoEntry {
                layer: self.canvas.active_layer(),
                snapshot,
            });
            if self.undo_stack.len() > MAX_UNDO {
                self.undo_stack.remove(0);
            }
            self.redo_stack.clear();
            self.modified = true;
        }
    }

    /// Undo the last operation.
    fn undo(&mut self) {
        if let Some(entry) = self.undo_stack.pop() {
            // Save current state for redo before restoring.
            let current_layer = self.canvas.active_layer();
            self.canvas.set_active_layer(entry.layer);
            if let Some(current_snap) = self.canvas.snapshot_active() {
                self.redo_stack.push(UndoEntry {
                    layer: entry.layer,
                    snapshot: current_snap,
                });
            }
            self.canvas.restore_active(&entry.snapshot);
            self.canvas.set_active_layer(current_layer);
            self.modified = true;
        }
    }

    /// Redo the last undone operation.
    fn redo(&mut self) {
        if let Some(entry) = self.redo_stack.pop() {
            let current_layer = self.canvas.active_layer();
            self.canvas.set_active_layer(entry.layer);
            if let Some(current_snap) = self.canvas.snapshot_active() {
                self.undo_stack.push(UndoEntry {
                    layer: entry.layer,
                    snapshot: current_snap,
                });
            }
            self.canvas.restore_active(&entry.snapshot);
            self.canvas.set_active_layer(current_layer);
            self.modified = true;
        }
    }

    /// Apply the current tool at the cursor position.
    fn apply_tool(&mut self) {
        let w = self.canvas.width();
        let h = self.canvas.height();
        let cx = self.cursor_x;
        let cy = self.cursor_y;
        let color = self.color;

        match self.tool {
            Tool::Pencil | Tool::Eraser => {
                if !self.drawing {
                    self.push_undo();
                    self.drawing = true;
                }
                self.stroke((cx, cy), (cx, cy));
            },
            Tool::PickColor => {
                let c = self.canvas.get_pixel(cx.max(0) as u32, cy.max(0) as u32);
                if c.a != 0 {
                    self.pick_color(Color::rgb(c.r, c.g, c.b));
                }
                self.tool = self.tool_before_pick;
            },
            Tool::Fill => {
                // Filling with the colour already there changes nothing:
                // no undo step, redo history and modified flag kept.
                let at = (cy >= 0 && cx >= 0)
                    .then(|| (cy as u32 * w + cx as u32) as usize)
                    .and_then(|i| self.canvas.active_pixels_mut()?.get(i).copied());
                if at.is_none_or(|c| c == color) {
                    self.drawing = false;
                    return;
                }
                self.push_undo();
                if let Some(px) = self.canvas.active_pixels_mut() {
                    flood_fill(px, w, h, cx, cy, color);
                }
                self.canvas.refresh_flat();
                self.drawing = false;
            },
            Tool::Line
            | Tool::Rectangle
            | Tool::FilledRectangle
            | Tool::Circle
            | Tool::FilledCircle => {
                if self.drag_start.is_none() {
                    // The undo snapshot is taken when the shape is
                    // committed (`finish_shape`), so a cancelled shape
                    // leaves history and the modified flag alone.
                    self.drag_start = Some((cx, cy));
                    self.drawing = true;
                } else {
                    self.finish_shape();
                }
            },
        }
    }

    /// Paint (or erase) from `from` to `to` on the active layer with the
    /// current brush. The caller has taken the undo snapshot.
    fn stroke(&mut self, from: (i32, i32), to: (i32, i32)) {
        let (w, h) = (self.canvas.width(), self.canvas.height());
        let brush = self.brush_size;
        let color = if self.tool == Tool::Eraser {
            Color::rgba(0, 0, 0, 0)
        } else {
            self.color
        };
        if let Some(px) = self.canvas.active_pixels_mut() {
            draw_line(px, w, h, from.0, from.1, to.0, to.1, color, brush);
        }
        self.canvas.refresh_flat();
    }

    /// Finish a shape tool (line/rect/circle) stroke.
    fn finish_shape(&mut self) {
        let Some(start) = self.drag_start else {
            return;
        };
        self.push_undo();
        let mut canvas = std::mem::replace(&mut self.canvas, Canvas::new(1, 1));
        self.draw_shape(&mut canvas, start);
        self.canvas = canvas;
        self.stop_drawing();
    }

    /// Draw the current shape tool's shape from `start` to the cursor onto
    /// the active layer of `canvas`.
    fn draw_shape(&self, canvas: &mut Canvas, start: (i32, i32)) {
        let end = (self.cursor_x, self.cursor_y);
        draw_shape_on(canvas, self.tool, start, end, self.color, self.brush_size);
    }

    /// What the canvas shows: with a shape started, the shape as finishing
    /// it at the cursor would leave it.
    fn shown_pixels(&self) -> std::borrow::Cow<'_, [Color]> {
        let Some(start) = self.drag_start else {
            return (&self.canvas.pixels).into();
        };
        let mut canvas = self.canvas.clone();
        self.draw_shape(&mut canvas, start);
        canvas.pixels.into()
    }

    /// Select `tool`, remembering the one to return to after a pick.
    fn select_tool(&mut self, tool: Tool) {
        if tool == Tool::PickColor && self.tool != Tool::PickColor {
            self.tool_before_pick = self.tool;
        }
        self.tool = tool;
    }

    /// Paint with `color`, selecting its swatch if the palette has it.
    fn pick_color(&mut self, color: Color) {
        let pal = palette();
        self.palette_index = pal.iter().position(|c| *c == color).unwrap_or(pal.len());
        self.color = color;
    }

    /// Stop the current drawing stroke.
    fn stop_drawing(&mut self) {
        self.drawing = false;
        self.drag_start = None;
        self.stroke_at = None;
        self.dragging_shape = false;
    }

    /// Display name of the current file ("Untitled" before the first save).
    fn file_label(&self) -> String {
        let name = self
            .file_path
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .unwrap_or(tr!("ui.untitled"));
        let star = if self.modified { "*" } else { "" };
        format!("{name}{star}")
    }

    /// Name of the current palette colour.
    fn color_name(&self) -> &'static str {
        PALETTE_NAMES
            .get(self.palette_index)
            .copied()
            .unwrap_or("Custom")
    }

    /// Rebuild the text display lines.
    fn rebuild_display_lines(&mut self) {
        let grid_str = if self.show_grid { "ON" } else { "OFF" };
        let layer_name = self.canvas.layer_name(self.canvas.active_layer());
        let layer_count = self.canvas.layer_count();
        let active_idx = self.canvas.active_layer() + 1;
        let drag_info = if let Some((sx, sy)) = self.drag_start {
            format!("  From: ({sx}, {sy})")
        } else {
            String::new()
        };

        self.display_lines = vec![
            // Canvas dimensions only — the app title already shows in the
            // WM / app-chrome title bar.
            format!(
                "Canvas: {}x{}  File: {}",
                self.canvas.width(),
                self.canvas.height(),
                self.file_label()
            ),
            "\u{2500}".repeat(30),
            format!(
                "  Tool: {}  Color: {} ({})  Size: {}",
                self.tool.name(),
                "\u{2588}\u{2588}",
                self.color_name(),
                self.brush_size,
            ),
            format!("  [Grid: {grid_str}]"),
            format!(
                "  Cursor: ({}, {}){drag_info}",
                self.cursor_x, self.cursor_y,
            ),
            format!("  Layer: {layer_name} ({active_idx}/{layer_count})"),
            "\u{2500}".repeat(30),
            format!(
                "  Undo: {}  Redo: {}",
                self.undo_stack.len(),
                self.redo_stack.len(),
            ),
        ];
        if let Some(status) = &self.status {
            self.display_lines.push(format!("  {status}"));
        }
        self.content.lines = self.display_lines.clone();
    }

    /// Move the cursor, clamping to canvas bounds.
    fn move_cursor(&mut self, dx: i32, dy: i32) {
        let new_x = self.cursor_x + dx;
        let new_y = self.cursor_y + dy;
        self.cursor_x = new_x.clamp(0, self.canvas.width() as i32 - 1);
        self.cursor_y = new_y.clamp(0, self.canvas.height() as i32 - 1);
    }

    /// Cycle to the next palette color.
    fn cycle_color(&mut self) {
        // Past the end is a picked colour that is not in the palette.
        let next = self.palette_index + 1;
        self.select_color(if next < palette().len() { next } else { 0 });
    }

    /// Select palette entry `index`.
    fn select_color(&mut self, index: usize) {
        let pal = palette();
        if let Some(c) = pal.get(index) {
            self.palette_index = index;
            self.color = *c;
        }
    }

    /// Cycle brush size 1-5.
    pub fn cycle_brush_size(&mut self) {
        self.brush_size = (self.brush_size % 5) + 1;
    }

    /// Create a new canvas with the given dimensions.
    pub fn new_canvas(&mut self, width: u32, height: u32) {
        let w = width.clamp(8, io::MAX_SIDE);
        let h = height.clamp(8, io::MAX_SIDE);
        self.canvas = Canvas::new(w, h);
        self.reset_after_canvas_change();
        self.file_path = None;
        self.rebuild_display_lines();
    }

    /// Reset cursor / history after the canvas was replaced.
    fn reset_after_canvas_change(&mut self) {
        self.cursor_x = (self.canvas.width() / 2) as i32;
        self.cursor_y = (self.canvas.height() / 2) as i32;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.stop_drawing();
        self.modified = false;
    }

    /// Dispatch a menu-bar / shortcut action by id.
    fn run_menu_action(&mut self, id: &str) -> AppAction {
        self.stop_drawing();
        match id {
            "file.new" => {
                let size = Leave::New(self.canvas.width(), self.canvas.height());
                return self.request_leave(size);
            },
            "file.open" => return self.request_leave(Leave::Open),
            "file.save" => self.pending_io.push(PaintIo::Save),
            "file.save_as" => self.pending_io.push(PaintIo::SaveAs),
            "file.exit" => return self.request_leave(Leave::Exit),
            "edit.undo" => self.undo(),
            "edit.redo" => self.redo(),
            "edit.clear" => {
                self.push_undo();
                if self.canvas.active_layer() == 0 {
                    self.canvas.fill(Color::rgb(255, 255, 255));
                } else {
                    self.canvas.clear();
                }
            },
            "layer.add" => {
                let n = self.canvas.layer_count();
                let idx = self.canvas.add_layer(&format!("Layer {n}"));
                self.canvas.set_active_layer(idx);
                self.modified = true;
            },
            "layer.next" => {
                let next = (self.canvas.active_layer() + 1) % self.canvas.layer_count().max(1);
                self.canvas.set_active_layer(next);
            },
            "layer.toggle" => {
                self.canvas
                    .toggle_layer_visibility(self.canvas.active_layer());
                self.modified = true;
            },
            "view.grid" => self.show_grid = !self.show_grid,
            "brush.color.next" => self.cycle_color(),
            "brush.color.prev" => {
                let len = palette().len();
                self.select_color(self.palette_index.checked_sub(1).unwrap_or(len - 1));
            },
            _ => {
                if let Some(n) = id.strip_prefix("brush.size.").and_then(|n| n.parse().ok()) {
                    self.brush_size = n;
                } else if let Some(t) = id
                    .strip_prefix("tool.")
                    .and_then(|i| i.parse::<usize>().ok())
                    .and_then(|i| Tool::ALL.get(i))
                {
                    self.select_tool(*t);
                } else if let Some((w, h)) = id
                    .strip_prefix("file.new.")
                    .and_then(|s| s.split_once('x'))
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))
                {
                    return self.request_leave(Leave::New(w, h));
                }
            },
        }
        self.rebuild_display_lines();
        AppAction::None
    }

    /// Map a keyboard shortcut to a menu action id.
    fn shortcut_action(key: &Key, mods: Modifiers) -> Option<&'static str> {
        let cmd = mods.ctrl() || mods.super_key();
        let lower = match key {
            Key::Char(c) => c.to_ascii_lowercase(),
            _ => return None,
        };
        if cmd && !mods.alt() {
            return match (lower, mods.shift()) {
                ('s', true) => Some("file.save_as"),
                ('s', false) => Some("file.save"),
                ('n', _) => Some("file.new"),
                ('o', _) => Some("file.open"),
                ('z', true) | ('y', _) => Some("edit.redo"),
                ('z', false) => Some("edit.undo"),
                _ => None,
            };
        }
        if mods.has_command() {
            return None;
        }
        match lower {
            'g' => Some("view.grid"),
            _ => None,
        }
    }
}

impl App for PaintApp {
    fn title(&self) -> &str {
        &self.content.title
    }

    fn path(&self) -> &str {
        &self.content.app_path
    }

    fn handle_input(&mut self, button: &Button, vfs: &dyn Vfs) -> AppAction {
        if self.close_requested {
            return AppAction::Exit;
        }
        if self.prompt_open {
            return self.prompt_button(button, vfs);
        }
        match self.menu.handle_button(button, self.content_size.0) {
            MenuKey::Ignored => {},
            MenuKey::Handled => return AppAction::None,
            MenuKey::Activate(id) => {
                let action = self.run_menu_action(&id);
                self.service_picker(vfs);
                return action;
            },
        }
        if self.picker.is_some() {
            self.handle_picker_input(button, vfs, self.picker_rows);
            self.rebuild_display_lines();
            return AppAction::None;
        }
        self.status = None;
        match button {
            Button::Up => self.dpad(0, -1),
            Button::Down => self.dpad(0, 1),
            Button::Left => self.dpad(-1, 0),
            Button::Right => self.dpad(1, 0),
            Button::Confirm => {
                // Pencil / Eraser: Confirm puts the pen down and paints,
                // pressing it again lifts the pen (otherwise every later
                // d-pad move kept painting).
                if self.drawing && self.tool.is_freehand() {
                    self.stop_drawing();
                } else {
                    self.apply_tool();
                }
            },
            Button::Triangle => {
                self.stop_drawing();
                self.select_tool(self.tool.next());
            },
            Button::Square => {
                self.cycle_color();
            },
            Button::Start => {
                self.stop_drawing();
                self.undo();
            },
            Button::Select => {
                self.stop_drawing();
                self.menu.open_first(self.content_size.0);
            },
            // Lift the pen / give up the shape first, then leave.
            Button::Cancel if self.drawing => self.stop_drawing(),
            Button::Cancel => return self.request_leave(Leave::Exit),
        }
        self.rebuild_display_lines();
        AppAction::None
    }

    fn handle_key(&mut self, key: &Key, mods: Modifiers, vfs: &dyn Vfs) -> Option<AppAction> {
        if self.prompt_open {
            return Some(self.prompt_key(key, mods, vfs));
        }
        if self.picker.is_some() {
            // Arrows / Enter / Esc reach the picker via their d-pad twins.
            return None;
        }
        // F10 opens the menu bar; an open menu takes every key.
        let (cw, ch) = self.content_size;
        let bar_w = self.layout_at(0, 0, cw, ch).menu.w;
        match self.menu.handle_key(*key, bar_w) {
            MenuKey::Ignored => {},
            MenuKey::Handled => return Some(AppAction::None),
            MenuKey::Activate(id) => {
                let action = self.run_menu_action(&id);
                self.service_picker(vfs);
                return Some(action);
            },
        }
        match key {
            Key::Char('[') if !mods.has_command() => {
                self.brush_size = self.brush_size.saturating_sub(1).max(1);
            },
            Key::Char(']') if !mods.has_command() => {
                self.brush_size = (self.brush_size + 1).min(5);
            },
            _ => {
                let id = Self::shortcut_action(key, mods)?;
                let action = self.run_menu_action(id);
                // Ctrl+O opens the picker: list the files right away.
                self.service_picker(vfs);
                return Some(action);
            },
        }
        self.rebuild_display_lines();
        Some(AppAction::None)
    }

    fn apply_vfs_ops(&mut self, vfs: &mut dyn Vfs) -> bool {
        let mut changed = self.service_picker(vfs);
        for op in std::mem::take(&mut self.pending_io) {
            let result = match op {
                PaintIo::Save => self.save_to_vfs(vfs),
                PaintIo::SaveAs => self.save_as_to_vfs(vfs),
            };
            let saved = result.is_ok();
            self.report(result.map(|p| tr!("paint.saved", path = p)));
            self.after_save(saved);
            changed = true;
        }
        if changed {
            self.rebuild_display_lines();
        }
        changed
    }

    fn has_unsaved_changes(&self) -> bool {
        self.modified
    }

    fn on_close_requested(&mut self, _vfs: &dyn Vfs) -> AppAction {
        self.menu.close();
        self.picker = None;
        self.stop_drawing();
        self.request_leave(Leave::Exit)
    }

    fn take_close_request(&mut self) -> bool {
        // Input handlers keep answering Exit; report it to the host once.
        self.close_requested && self.leaving.take().is_some()
    }

    fn layout(&mut self, cw: u32, ch: u32, _at: &ActiveTheme) {
        if self.menu_locale != get_locale() {
            self.menu = default_menu_bar();
            self.menu_locale = get_locale();
        }
        self.content_size = (cw, ch);
        let l = self.layout_at(0, 0, cw, ch);
        self.menu.set_room(ch.saturating_sub(l.menu.h));
        self.pan = l.pan_to_show(self.pan, self.cursor_x, self.cursor_y);
        self.picker_rows = l.picker_rows();
    }

    /// The wheel scrolls the Open picker's list; over the canvas it does
    /// nothing (Up / Down would move the drawing cursor).
    fn handle_scroll(&mut self, delta: i32, vfs: &dyn Vfs) -> bool {
        if self.picker.is_none() {
            return false;
        }
        let button = if delta < 0 { Button::Up } else { Button::Down };
        for _ in 0..delta.unsigned_abs().min(oasis_app_core::MAX_WHEEL_STEPS) {
            self.handle_picker_input(&button, vfs, self.picker_rows);
        }
        delta != 0
    }

    fn handle_click(&mut self, lx: i32, ly: i32, vfs: &dyn Vfs) -> AppAction {
        let (cw, ch) = self.content_size;
        let action = self.click(lx, ly, cw, ch);
        // A click can open the picker or choose a file: list / load now.
        self.service_picker(vfs);
        action
    }

    fn handle_drag(&mut self, lx: i32, ly: i32, _vfs: &dyn Vfs) -> bool {
        let (cw, ch) = self.content_size;
        let l = self.layout_at(0, 0, cw, ch);
        if let Some(from) = self.stroke_at {
            let to = l.canvas_pos(lx, ly);
            self.stroke(from, to);
            self.stroke_at = Some(to);
        } else if !self.dragging_shape {
            return false;
        }
        let Some((x, y)) = l.nearest_visible_pixel(lx, ly) else {
            return false;
        };
        (self.cursor_x, self.cursor_y) = (x, y);
        self.rebuild_display_lines();
        true
    }

    fn handle_drag_end(&mut self, _vfs: &dyn Vfs) -> bool {
        let cursor = (self.cursor_x, self.cursor_y);
        if self.stroke_at.is_some() {
            self.stop_drawing();
        } else if self.dragging_shape && self.drag_start != Some(cursor) {
            self.finish_shape();
        } else {
            // A press without motion: the start of a two-click shape.
            self.dragging_shape = false;
            return false;
        }
        self.rebuild_display_lines();
        true
    }

    fn draw_windowed(
        &self,
        cx: i32,
        cy: i32,
        cw: u32,
        ch: u32,
        backend: &mut dyn SdiBackend,
        at: &ActiveTheme,
    ) -> oasis_types::error::Result<()> {
        self.draw_paint(cx, cy, cw, ch, backend, at)
    }

    fn lines(&self) -> &[String] {
        &self.content.lines
    }
}

/// Draw `tool`'s shape from `start` to `end` on the active layer.
fn draw_shape_on(
    canvas: &mut Canvas,
    tool: Tool,
    start: (i32, i32),
    end: (i32, i32),
    color: Color,
    brush: u32,
) {
    let (w, h) = (canvas.width(), canvas.height());
    let ((sx, sy), (ex, ey)) = (start, end);
    let (x0, y0, x1, y1) = (sx.min(ex), sy.min(ey), sx.max(ex), sy.max(ey));
    let radius = f64::from(ex - sx).hypot(f64::from(ey - sy)) as u32;
    let Some(px) = canvas.active_pixels_mut() else {
        return;
    };
    match tool {
        Tool::Line => draw_line(px, w, h, sx, sy, ex, ey, color, brush),
        Tool::Rectangle => {
            for (ax, ay, bx, by) in [
                (x0, y0, x1, y0),
                (x0, y1, x1, y1),
                (x0, y0, x0, y1),
                (x1, y0, x1, y1),
            ] {
                draw_line(px, w, h, ax, ay, bx, by, color, brush);
            }
        },
        Tool::FilledRectangle => {
            let (rw, rh) = ((x1 - x0) as u32 + 1, (y1 - y0) as u32 + 1);
            draw_filled_rect(px, w, h, x0, y0, rw, rh, color);
        },
        Tool::Circle if brush <= 1 => draw_circle(px, w, h, sx, sy, radius, color),
        Tool::Circle => {
            // Stamp the brush along the 1 px outline.
            let mark = Color::rgb(255, 255, 255);
            let mut mask = vec![Color::rgba(0, 0, 0, 0); px.len()];
            draw_circle(&mut mask, w, h, sx, sy, radius, mark);
            for (i, _) in mask.iter().enumerate().filter(|(_, m)| **m == mark) {
                let (x, y) = ((i as u32 % w) as i32, (i as u32 / w) as i32);
                draw_brush(px, w, h, x, y, brush, color);
            }
        },
        Tool::FilledCircle => draw_filled_circle(px, w, h, sx, sy, radius, color),
        Tool::Pencil | Tool::Eraser | Tool::Fill | Tool::PickColor => {},
    }
    canvas.refresh_flat();
}

impl PaintApp {
    /// One d-pad step; with the pen down it paints.
    fn dpad(&mut self, dx: i32, dy: i32) {
        self.move_cursor(dx, dy);
        if self.drawing && self.tool.is_freehand() {
            self.apply_tool();
        }
    }

    /// The layout of a `cw` x `ch` content area at `(cx, cy)` under the
    /// current pan (what drawing and click hit-testing both use).
    fn layout_at(&self, cx: i32, cy: i32, cw: u32, ch: u32) -> PaintLayout {
        let (w, h) = (self.canvas.width(), self.canvas.height());
        PaintLayout::compute_panned(cx, cy, cw, ch, w, h, self.pan)
    }

    /// Content-area click (menu, tools, palette, picker, canvas).
    fn click(&mut self, lx: i32, ly: i32, cw: u32, ch: u32) -> AppAction {
        if self.close_requested {
            return AppAction::Exit;
        }
        let l = self.layout_at(0, 0, cw, ch);

        // 0. The unsaved-changes prompt is modal.
        if self.prompt_open {
            return match UnsavedChoice::at(l.prompt_area(), lx, ly) {
                Some(choice) => self.prompt_choose(choice),
                None => AppAction::None,
            };
        }

        // 1. Menu bar and its drop-down.
        match self
            .menu
            .hit_test(lx, ly, l.menu.x, l.menu.y, l.menu.w, l.menu.h)
        {
            MenuHit::Label(i) => {
                if self.menu.open == Some(i) {
                    self.menu.close();
                } else {
                    self.menu.open = Some(i);
                    self.menu.hovered_item = None;
                }
                return AppAction::None;
            },
            MenuHit::Item { id } => {
                self.menu.close();
                return self.run_menu_action(&id);
            },
            MenuHit::NoOp => return AppAction::None,
            MenuHit::Outside => {
                if self.menu.is_open() {
                    self.menu.close();
                    return AppAction::None;
                }
            },
        }

        // 2. Open picker is modal: a row click loads, anything else closes.
        if let Some(picker) = &mut self.picker {
            let count = picker.files.as_ref().map_or(0, Vec::len);
            match l.picker_row_at(lx, ly).map(|r| r + picker.scroll) {
                Some(idx) if idx < count => {
                    picker.selected = idx;
                    picker.load = picker.files.as_ref().and_then(|f| f.get(idx)).cloned();
                },
                Some(_) => {},
                None => self.picker = None,
            }
            return AppAction::None;
        }

        // 3. Palette swatches.
        if let Some(i) = l.swatch_at(lx, ly) {
            self.select_color(i);
            self.rebuild_display_lines();
            return AppAction::None;
        }

        // 4. Canvas.
        let Some((px, py)) = l.canvas_pixel_at(lx, ly) else {
            return AppAction::None;
        };
        self.status = None;
        self.cursor_x = px;
        self.cursor_y = py;
        if self.tool.is_freehand() {
            // Every press is its own stroke (one undo step), continued by
            // `handle_drag` until the release.
            self.stop_drawing();
            self.apply_tool();
            self.drawing = false;
            self.stroke_at = Some((px, py));
        } else {
            self.apply_tool();
            self.dragging_shape = self.drag_start.is_some();
        }
        self.rebuild_display_lines();
        AppAction::None
    }
}

#[cfg(test)]
mod tests;
