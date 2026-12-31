// SPDX-License-Identifier: MPL-2.0
//! Resumable **Adv98V 1.70.47 and 1.75.63 (R8)** virtual machine (`adopt` mode).
//!
//! MES control flow follows the boot script and command tables in the
//! two disk sets. Register assignments for two-level menus are inferred
//! from the corresponding AF predicates. DOS extensions are mapped by name.

mod exreg;
mod extensions;
use crate::gpc::{self, GpaFile, GpcImage, scale_rgb};
use crate::script::{
    self, RegOp, decode_flag_token, decode_hira_byte, decode_reg_token, decode_sjis_pair,
    is_sjis_lead, read_cstr, read_num, read_quoted_str, skip_balanced_for, skip_branch_item_for,
};
use crate::uso;
use crate::vfs::{Adv98vAssets, Adv98vSaves};
use std::sync::Arc;

const MAX_CALL_DEPTH: usize = 32;
const MAX_MACROS: usize = 64;
const MAX_GPA_SLOTS: usize = 2;
// Approximate the PC-98 display clock in host milliseconds. C2 contains
// raw frame codes, not a Shift-JIS file name. A ~ joins the next two frame changes.
const FRAME_MS: u64 = 56;
#[derive(Clone, Debug)]
struct Sequence {
    codes: Vec<u8>,
    cursor: usize,
    due: u64,
    pending: u16,
}
const MAX_LOOP_ITERS: usize = 256;
const NAME_MACRO: [u8; 6] = [0x81, 0x96, 0x81, 0x96, 0x81, 0x96];

/// Wait state returned by [`Vm::step`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepOutcome {
    /// Yielded after executing an instruction budget.
    Running,
    /// Waiting for any click or confirm key (`0xAB` or `0x8190`).
    WaitKey,
    /// Waiting for a timer deadline in milliseconds (`now_ms >= deadline`).
    WaitTimer(u64),
    /// Waiting for the user to choose one entry from [`Vm::menu`].
    WaitMenu,
    /// Script reached EOF or returned cleanly.
    Halted,
    /// Unrecoverable error with script context.
    Error(String),
}

/// Abstract input events fed into the VM each tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmInput {
    pub confirm: bool,
    pub cancel: bool,
    pub up: bool,
    pub down: bool,
    pub left: bool,
    pub right: bool,
    pub pointer_x: i32,
    pub pointer_y: i32,
    pub click_left: bool,
    pub click_right: bool,
}

/// One displayed glyph/string queued on the PC-98 text plane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextDraw {
    pub x: u16,
    pub y: u16,
    pub color: u8,
    pub text: String,
    pub emphasized: bool,
}

/// Active choice menu presented by opcode `0xAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    /// Logical option index matching the original `REG[S]` value.
    pub id: u8,
    pub text: String,
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Debug)]
pub struct ActiveMenu {
    pub items: Vec<MenuItem>,
    pub selected: usize,
    pub allow_cancel: bool,
    pub step_x: u16,
    pub step_y: u16,
}

/// Active text window geometry (matches `0xd016..0xd01d`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextWindow {
    /// Left edge in 8-pixel text columns (`0..=79`).
    pub col_left: u16,
    /// Top edge in pixels (`0..=399`).
    pub y_top: u16,
    /// Right edge in 8-pixel text columns (`0..=79`).
    pub col_right: u16,
    /// Bottom edge in pixels (`0..=399`).
    pub y_bottom: u16,
}

impl Default for TextWindow {
    fn default() -> Self {
        Self {
            col_left: 0,
            y_top: 0,
            col_right: 79,
            y_bottom: 399,
        }
    }
}

#[derive(Clone, Debug)]
struct ScriptFrame {
    name: String,
    bytes: Vec<u8>,
    pc: usize,
    dispatch_return: Vec<usize>,
    /// Return positions for inline `0x816F`/`0x8170` loops.
    loop_marker: usize,
    /// Repeat stack for `0xBB` (`end_pc`, `body_pc`, `remaining`).
    repeats: Vec<(usize, usize, usize)>,
}

/// Pending animation / fade / scroll effect run on the host clock.
#[derive(Clone, Debug)]
enum ActiveEffect {
    Palette {
        frames: Vec<[[u8; 3]; 16]>,
        start: u64,
    },
    Fade {
        from: u8,
        to: u8,
        step_ms: u64,
        next_ms: u64,
    },
    ScrollReveal {
        image: GpcImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        dir: u16,
        progress: i32,
        step_px: i32,
        step_ms: u64,
        next_ms: u64,
    },
    AppearReveal {
        image: GpcImage,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        step: i32,
        progress: i32,
        step_ms: u64,
        next_ms: u64,
    },
    WhiteFlash {
        until_ms: u64,
    },
}

/// Diagnostic snapshot (counts and identifiers only; no game text).
#[derive(Clone, Debug, Default)]
pub struct VmDiagnostics {
    pub script: String,
    pub pc: usize,
    pub dispatches: u64,
    pub warnings: Vec<String>,
    pub current_bgm: Option<String>,
    pub last_se_bank: Option<String>,
}

/// Only the last change per channel can be audible between VM yields.
#[derive(Debug)]
pub enum Sound {
    Play { data: Arc<[u8]>, fade_ms: u32 },
    Stop { fade_ms: u32 },
}

/// Pure resumable Adv98V VM.
pub struct Vm {
    r8: bool,
    input: VmInput,
    polled: bool,
    back: crysirror_pc98::Page,
    access_back: bool,
    acte_debug: bool,
    palette_backup: [[u8; 3]; 16],
    help: Vec<u8>,
    operator_result: usize,
    extended_base: usize,
    cursor: extensions::Cursor,
    blink: Option<extensions::Blink>,
    map_backup: Option<String>,
    icons: Vec<u8>,
    icon_enabled: [bool; 16],
    hovered: Option<usize>,
    ext: exreg::Extended,
    blocks: Box<[u8]>,
    char_delay: u16,
    char_due: Option<u64>,
    cache: std::collections::BTreeMap<String, GpcImage>,
    hit_map: Vec<u8>,
    hit_wait: Option<(usize, u8)>,
    // R8 exposes a separate 8 KiB script buffer for numeric CALL_MES.
    script_buffer: Vec<u8>,
    menu_flags: u16,
    /// 1024 bit flags (`ds:[0x0000..0x0080]`, LSB-first per byte).
    pub flags: [u8; 128],
    /// 26 4-bit registers `A..Z` (`ds:[0x0080..0x009A]`).
    pub regs: [u8; 26],
    /// Loaded player name substitution (`NAME.DEF`, replaces `0x8196 × 3`).
    pub name_def: Vec<u8>,
    /// Active text window.
    pub window: TextWindow,
    /// Cursor position (col in 8px units, y in pixels).
    pub cursor_col: u16,
    pub cursor_y: u16,
    pub text_color: u8,
    pub text_bg: u8,
    pub clear_attr: u8,
    pub text_mode: u16,
    pub text_visible: bool,
    pub wait_speed: u16,
    pub text_speed: u16,
    pub screen_mode: u16,
    pub drives: [u8; 2],
    pub menu_step_x: u16,
    pub menu_step_y: u16,
    /// Cycling counter for `0xB3`.
    next_branch: usize,
    /// Simple deterministic LCG seed for `0xB2` (`BRANCH_RAND`).
    rng_state: u32,
    /// Active 640×400 indexed graphics plane (4-bit color indices `0..=15`).
    pub page: crysirror_pc98::Page,
    pub frame_dirty: bool,
    pub graphics_dirty: bool,
    /// Active text draws on the text plane (cleared by `CLS` / window reset).
    pub text_draws: Vec<TextDraw>,
    /// Loaded GPC image staging buffer (`0xC9`).
    loaded_gpc: [Option<GpcImage>; 2],
    /// Loaded GPA animation buffers (`0xC1`).
    loaded_gpa: [Option<GpaFile>; MAX_GPA_SLOTS],
    sequences: [Option<Sequence>; MAX_GPA_SLOTS],
    animation_color: [u8; 2],
    ink: u8,
    /// Loaded macro bodies (`0xB9` / `0xBA`).
    macros: Vec<Vec<u8>>,
    /// Loaded `.TCM` plugin hint by address (`0xC8` -> `0xCD`).
    loaded_tcm: std::collections::BTreeMap<u16, String>,
    effects: Vec<Arc<[u8]>>,
    music: Option<(String, Arc<[u8]>)>,
    /// BGM and SE, respectively. Consumed by the owner at each yield.
    pub sounds: [Option<Sound>; 2],
    /// Active call/script stack.
    stack: Vec<ScriptFrame>,
    /// Active menu if waiting in `0xAD`.
    pub menu: Option<ActiveMenu>,
    /// Pending `0xAE` hotspot loop resume state.
    hotspot_loop: Option<HotspotState>,
    pointer: Option<(i32, i32)>,
    /// Active timed visual effect.
    effect: Option<ActiveEffect>,
    /// Active wait state.
    wait_key: bool,
    wait_clear_after_key: bool,
    wait_until_ms: Option<u64>,
    /// Deferred chain/load request triggered by `0xB1`/`0xBF`.
    pending_chain: Option<String>,
    /// Pending BGM name for diagnostics/host audio.
    pub current_bgm: Option<String>,
    pub last_se_bank: Option<String>,
    /// Pending script name for `0xB1` before loading.
    pub script_name: String,
    pub halted: bool,
    pub fault: Option<String>,
    pub dispatches: u64,
    pub warnings: Vec<String>,
    /// Cached line buffer for coalescing consecutive glyphs at the same spot.
    pending_text: String,
    pending_text_x: u16,
    pending_text_y: u16,
    pending_text_color: u8,
    /// Current `now_ms` supplied by host.
    now_ms: u64,
}

#[derive(Clone, Debug)]
struct HotspotState {
    main: ActiveMenu,
    children: Vec<Vec<MenuItem>>,
    parent: Option<u8>,
}

fn hit_value(data: &[u8], x: i32, y: i32) -> Result<u8, String> {
    if data.len() < 5 || data[0] != 0 {
        return Err("invalid CLM header".into());
    }
    let col = x.div_euclid(8) - i32::from(data[1]);
    let row = y.div_euclid(8) - i32::from(data[2]);
    if col < 0 || row < 0 || col >= data[3] as i32 || row >= data[4] as i32 {
        return Ok(0);
    }
    let idx = (row * data[3] as i32 + col) as usize;
    let v = *data.get(5 + idx / 2).ok_or("truncated CLM")?;
    Ok(if idx % 2 == 0 { v >> 4 } else { v & 15 })
}

impl Default for Vm {
    fn default() -> Self {
        Self::new()
    }
}

impl Vm {
    pub fn new() -> Self {
        // Classic PC-98 default 16-color palette (index 15 = white, 0 = black).
        let mut palette = [[0u8; 3]; 16];
        palette[1] = [0, 0, 255];
        palette[2] = [255, 0, 0];
        palette[3] = [255, 0, 255];
        palette[4] = [0, 255, 0];
        palette[5] = [0, 255, 255];
        palette[6] = [255, 255, 0];
        palette[7] = [255, 255, 255];
        palette[8] = [85, 85, 85];
        palette[9] = [85, 85, 255];
        palette[10] = [255, 85, 85];
        palette[11] = [255, 85, 255];
        palette[12] = [85, 255, 85];
        palette[13] = [85, 255, 255];
        palette[14] = [255, 255, 85];
        palette[15] = [255, 255, 255];

        Self {
            r8: false,
            input: VmInput::default(),
            polled: false,
            back: crysirror_pc98::Page::new(palette),
            access_back: false,
            acte_debug: false,
            palette_backup: palette,
            help: Vec::new(),
            operator_result: 0,
            extended_base: 0,
            cursor: Default::default(),
            blink: None,
            map_backup: None,
            icons: Vec::new(),
            icon_enabled: [true; 16],
            hovered: None,
            ext: Default::default(),
            blocks: vec![255; 160 * 100].into_boxed_slice(),
            char_delay: 0,
            char_due: None,
            cache: Default::default(),
            hit_map: vec![0; 80 * 50],
            hit_wait: None,
            script_buffer: Vec::new(),
            menu_flags: 0,
            flags: [0; 128],
            regs: [0; 26],
            name_def: Vec::new(),
            window: TextWindow::default(),
            cursor_col: 0,
            cursor_y: 0,
            text_color: 15,
            text_bg: 0,
            clear_attr: 0,
            text_mode: 0,
            text_visible: true,
            wait_speed: 0x370,
            text_speed: 50,
            screen_mode: 3,
            drives: [0, 1],
            menu_step_x: 1,
            menu_step_y: 1,
            next_branch: 0,
            rng_state: 0x1357_9BDF,
            page: crysirror_pc98::Page::new(palette),
            frame_dirty: true,
            graphics_dirty: true,
            text_draws: Vec::new(),
            loaded_gpc: [None, None],
            loaded_gpa: Default::default(),
            sequences: Default::default(),
            animation_color: [16; 2],
            ink: 15,
            macros: vec![Vec::new(); MAX_MACROS],
            loaded_tcm: Default::default(),
            effects: vec![],
            music: None,
            sounds: [None, None],
            stack: Vec::new(),
            menu: None,
            hotspot_loop: None,
            pointer: None,
            effect: None,
            wait_key: false,
            wait_clear_after_key: false,
            wait_until_ms: None,
            pending_chain: None,
            current_bgm: None,
            last_se_bank: None,
            script_name: String::new(),
            halted: false,
            fault: None,
            dispatches: 0,
            warnings: Vec::new(),
            pending_text: String::new(),
            pending_text_x: 0,
            pending_text_y: 0,
            pending_text_color: 15,
            now_ms: 0,
        }
    }

    /// Loads `ADV98V/ADV98V.INI` (or an explicit starting `.MES` script) and
    /// initializes the VM call stack.
    pub fn boot(&mut self, assets: &dyn Adv98vAssets, entry: Option<&str>) -> Result<(), String> {
        self.stack.clear();
        self.halted = false;
        self.fault = None;
        let path = entry.unwrap_or("adv98v/adv98v.ini");
        let Some(bytes) = assets.read_asset(path, Some(0)) else {
            return Err(format!("missing Adv98V entry script: {path}"));
        };
        if entry.is_none() {
            self.r8 = bytes
                .windows(b"1.75.63(R8)".len())
                .any(|s| s.eq_ignore_ascii_case(b"1.75.63(R8)"));
        }
        self.push_script(path, bytes);
        Ok(())
    }

    pub fn diagnostics(&self) -> VmDiagnostics {
        let (script, pc) = self
            .stack
            .last()
            .map(|f| (f.name.clone(), f.pc))
            .unwrap_or_else(|| (self.script_name.clone(), 0));
        VmDiagnostics {
            script,
            pc,
            dispatches: self.dispatches,
            warnings: self.warnings.clone(),
            current_bgm: self.current_bgm.clone(),
            last_se_bank: self.last_se_bank.clone(),
        }
    }

    /// Renders the 640×400 indexed graphics plane with current brightness fade
    /// (`0..=15`) into an RGBA8 buffer. Text glyphs are composited separately
    /// by the host adapter using CrySirror's shared `FontLibrary`.
    pub fn render_graphics_rgba(&self) -> Vec<u8> {
        let mut pixels = self.page.rgba();
        if !self.text_visible {
            for p in pixels.chunks_exact_mut(4) {
                p[..3].fill(0)
            }
        }
        if let Some(i) = self.hovered
            && let Some(row) = self.icons.get(i * 30..i * 30 + 30)
            && row[16] != 0
        {
            let [x0, y0, x1, y1] =
                [8, 10, 12, 14].map(|n| usize::from(u16::from_le_bytes([row[n], row[n + 1]])));
            let rgb = self.scaled_color(row[17]);
            for y in y0..=y1.min(399) {
                for x in x0..=x1.min(639) {
                    if x == x0 || x == x1 || y == y0 || y == y1 {
                        let pos = (y * 640 + x) * 4;
                        pixels[pos..pos + 3].copy_from_slice(&rgb);
                    }
                }
            }
        }
        for (i, &attr) in self.blocks.iter().enumerate() {
            if attr > 7 {
                continue;
            }
            let x = (i % 160) * 4;
            let y = (i / 160) * 4;
            let rgb = [
                if attr & 2 != 0 { 255 } else { 0 },
                if attr & 4 != 0 { 255 } else { 0 },
                if attr & 1 != 0 { 255 } else { 0 },
            ];
            for row in y..y + 4 {
                for col in x..x + 4 {
                    let start = (row * 640 + col) * 4;
                    pixels[start..start + 3].copy_from_slice(&rgb);
                }
            }
        }
        self.cursor.paint(&mut pixels, &self.page, self.input);
        pixels
    }

    /// Returns a scaled palette RGB color for text rendering.
    pub fn scaled_color(&self, index: u8) -> [u8; 3] {
        if self.page.white_flash {
            return [255, 255, 255];
        }
        scale_rgb(
            self.page.palette[usize::from(index & 0x0F)],
            self.page.brightness,
        )
    }

    fn warn(&mut self, msg: String) {
        if self.warnings.len() < 64 && !self.warnings.contains(&msg) {
            self.warnings.push(msg);
        }
    }

    fn push_script(&mut self, name: &str, bytes: Vec<u8>) {
        self.script_name = name.to_string();
        self.stack.push(ScriptFrame {
            name: name.to_string(),
            bytes,
            pc: 0,
            dispatch_return: Vec::new(),
            loop_marker: 0,
            repeats: Vec::new(),
        });
    }

    fn get_flag(&self, idx_1based: usize) -> bool {
        Self::flag(&self.flags, idx_1based)
    }

    fn flag(flags: &[u8; 128], idx_1based: usize) -> bool {
        let idx = idx_1based.wrapping_sub(1) & 0x3FF;
        let byte = idx >> 3;
        let bit = 1u8 << (idx & 7);
        (flags[byte] & bit) != 0
    }

    fn set_flag(&mut self, idx_1based: usize, val: bool) {
        let idx = idx_1based.wrapping_sub(1) & 0x3FF;
        let byte = idx >> 3;
        let bit = 1u8 << (idx & 7);
        if val {
            self.flags[byte] |= bit;
        } else {
            self.flags[byte] &= !bit;
        }
    }

    fn get_reg(&self, idx: usize) -> u8 {
        self.regs.get(idx).copied().unwrap_or(0) & if self.r8 { 255 } else { 15 }
    }

    fn set_reg(&mut self, idx: usize, val: u8) {
        if let Some(slot) = self.regs.get_mut(idx) {
            *slot = if self.r8 { val } else { val & 15 };
        }
    }

    fn flush_text(&mut self) {
        if !self.pending_text.is_empty() {
            let text = std::mem::take(&mut self.pending_text);
            self.text_draws.push(TextDraw {
                x: self.pending_text_x,
                y: self.pending_text_y,
                color: self.pending_text_color,
                text,
                emphasized: false,
            });
            self.frame_dirty = true;
        }
    }

    fn emit_char(&mut self, ch: char, halfwidth: bool) {
        let col_w = if halfwidth { 1 } else { 2 };
        if self.cursor_col + col_w > self.window.col_right + 1 {
            self.newline();
        }
        let px_x = self.cursor_col * 8;
        let px_y = self.cursor_y;
        if self.pending_text.is_empty() {
            self.pending_text_x = px_x;
            self.pending_text_y = px_y;
            self.pending_text_color = self.text_color;
        } else if self.pending_text_color != self.text_color || self.pending_text_y != px_y {
            self.flush_text();
            self.pending_text_x = px_x;
            self.pending_text_y = px_y;
            self.pending_text_color = self.text_color;
        }
        // INT F6:09 clocks the corresponding mouth track only for
        // characters rendered in its configured ink.
        for (slot, seq) in self.sequences.iter_mut().enumerate() {
            if self.ink == self.animation_color[slot]
                && let Some(seq) = seq
            {
                if seq.pending == 0 {
                    seq.due = self.now_ms
                }
                seq.pending = seq.pending.saturating_add(1);
            }
        }
        self.pending_text.push(ch);
        self.cursor_col += col_w;
        if self.char_delay != 0 && !self.input.confirm && !self.input.click_left {
            self.char_due = Some(self.now_ms.saturating_add(u64::from(self.char_delay) * 10));
        }
        self.frame_dirty = true;
    }

    fn emit_str(&mut self, s: &str) {
        for ch in s.chars() {
            if ch == '\r' || ch == '\n' {
                self.newline();
            } else {
                let half = ch.is_ascii() || ('\u{FF61}'..='\u{FF9F}').contains(&ch);
                self.emit_char(ch, half);
            }
        }
    }

    fn newline(&mut self) {
        self.flush_text();
        self.cursor_col = self.window.col_left;
        let next_y = self.cursor_y.saturating_add(16);
        if next_y + 15 > self.window.y_bottom {
            // Scroll text draws inside this window up by 16 pixels.
            let x0 = self.window.col_left * 8;
            let x1 = (self.window.col_right + 1) * 8;
            let y0 = self.window.y_top;
            let y1 = self.window.y_bottom;
            self.text_draws.retain_mut(|d| {
                if d.x >= x0 && d.x < x1 && d.y >= y0 && d.y <= y1 {
                    if d.y < y0 + 16 {
                        return false;
                    }
                    d.y -= 16;
                }
                true
            });
            self.frame_dirty = true;
        } else {
            self.cursor_y = next_y;
        }
    }

    // INT F6:10 works in scanlines vertically and byte columns horizontally.
    fn scroll_window(&mut self, dir: u16, n: u16) {
        self.flush_text();
        let (l, t) = (self.window.col_left * 8, self.window.y_top);
        let (r, b) = ((self.window.col_right + 1) * 8, self.window.y_bottom + 1);
        if r <= l || b <= t {
            return;
        }
        let w = r - l;
        let h = b - t;
        let (dx, dy) = match dir {
            0 => (0, -i32::from(n.min(h))),
            1 => (0, i32::from(n.min(h))),
            2 => (-i32::from(n.saturating_mul(8).min(w)), 0),
            3 => (i32::from(n.saturating_mul(8).min(w)), 0),
            _ => return,
        };
        let [x, y, width, height] = [l, t, w, h].map(usize::from);
        let src = [
            x + (-dx).max(0) as usize,
            y + (-dy).max(0) as usize,
            width - dx.unsigned_abs() as usize,
            height - dy.unsigned_abs() as usize,
        ];
        let dst = [x + dx.max(0) as usize, y + dy.max(0) as usize];
        let page = if self.access_back {
            &mut self.back
        } else {
            &mut self.page
        };
        page.copy_region(None, src, dst);
        self.text_draws.retain_mut(|d| {
            if (l..r).contains(&d.x) && (t..b).contains(&d.y) {
                let x = i32::from(d.x) + dx;
                let y = i32::from(d.y) + dy;
                if !(i32::from(l)..i32::from(r)).contains(&x)
                    || !(i32::from(t)..i32::from(b)).contains(&y)
                {
                    return false;
                }
                d.x = x as u16;
                d.y = y as u16;
            }
            true
        });
        self.frame_dirty = true;
        self.graphics_dirty = true;
    }

    fn clear_window(&mut self, attr: u8) {
        self.flush_text();
        let x0 = self.window.col_left * 8;
        let x1 = (self.window.col_right + 1) * 8;
        let y0 = self.window.y_top;
        let y1 = self.window.y_bottom;
        if x1 > x0 {
            let page = if self.access_back {
                &mut self.back
            } else {
                &mut self.page
            };
            for y in y0..=y1 {
                let start = y as usize * 640;
                page.pixels[start + usize::from(x0)..start + usize::from(x1)].fill(attr & 15);
            }
            self.graphics_dirty = true;
        }
        self.text_draws
            .retain(|d| !(d.x >= x0 && d.x < x1 && d.y >= y0 && d.y <= y1));
        self.cursor_col = self.window.col_left;
        self.cursor_y = self.window.y_top;
        self.frame_dirty = true;
    }

    fn blit_gpc(&mut self, img: &GpcImage, apply_palette: bool) {
        if apply_palette {
            self.page.palette = img.palette;
        }
        self.page.blit(
            &img.pixels,
            [img.x, img.y, img.width, img.height],
            [0, 0, 639, 399],
            img.flags != 0,
        );
        self.graphics_dirty = true;
        self.frame_dirty = true;
    }

    fn blit_gpc_region(&mut self, img: &GpcImage, rx0: i32, ry0: i32, rx1: i32, ry1: i32) {
        self.page.palette = img.palette;
        self.page.blit(
            &img.pixels,
            [img.x, img.y, img.width, img.height],
            [rx0, ry0, rx1, ry1],
            false,
        );
        self.graphics_dirty = true;
        self.frame_dirty = true;
    }

    fn draw_frame(&mut self, slot: usize, number: usize) -> Result<(), String> {
        if number == 0 {
            return Ok(());
        }
        let Some(file) = self.loaded_gpa[slot].as_ref() else {
            self.warn(format!("GPA slot {slot} not loaded"));
            return Ok(());
        };
        // ADVBIOS INT F3:09 (2B7B..2B87) compares the zero-based code
        // with the loaded frame count. Out-of-range codes return at 2C60
        // without changing VRAM, including in the middle of a sequence.
        let Some(f) = file.frames.get(number - 1) else {
            return Ok(());
        };
        self.page.blit(
            &f.pixels,
            [f.x.saturating_add(7) & !7, f.y, f.width, f.height],
            [0, 0, 639, 399],
            false,
        );
        self.graphics_dirty = true;
        self.frame_dirty = true;
        Ok(())
    }

    fn reset_animation(&mut self) {
        for seq in self.sequences.iter_mut().flatten() {
            seq.cursor = 0;
            seq.pending = 0
        }
    }

    fn animate(&mut self, now: u64) -> Result<(), String> {
        for slot in 0..MAX_GPA_SLOTS {
            let Some(mut seq) = self.sequences[slot].take() else {
                continue;
            };
            // Bound catch-up after a suspended host. A hold retains the
            // previous tile, so render all commands in presentation order.
            for _ in 0..16 {
                if seq.pending == 0 || seq.due > now {
                    break;
                }
                if seq.cursor == seq.codes.len() {
                    seq.pending -= 1;
                    seq.cursor = 0;
                    if seq.pending == 0 {
                        break;
                    }
                }
                if seq.codes[seq.cursor] == b' ' {
                    seq.pending -= 1;
                    seq.cursor += 1;
                    seq.due = seq.due.saturating_add(FRAME_MS);
                    continue;
                }
                // Paired updates occur both at the start of a sequence
                // and between holds. Timing of the pair is approximate.
                let pair = seq.codes[seq.cursor] == if slot == 0 { b'~' } else { b'2' };
                seq.cursor += usize::from(pair);
                for _ in 0..if pair { 2 } else { 1 } {
                    let code = *seq.codes.get(seq.cursor).ok_or("truncated GPA command")?;
                    if code >= 0xb1 {
                        self.draw_frame(slot, usize::from(code - 0xb0))?;
                    }
                    seq.cursor += 1;
                }
                seq.due = seq.due.saturating_add(FRAME_MS);
            }
            self.sequences[slot] = Some(seq);
        }
        Ok(())
    }

    pub fn next_animation(&self) -> Option<u64> {
        self.sequences
            .iter()
            .flatten()
            .filter(|s| s.pending != 0)
            .map(|s| s.due)
            .chain(self.blink.as_ref().map(|b| b.next))
            .min()
    }

    fn r8_register(regs: &[u8; 26], op: u8, reg: u8, b: u8) -> (usize, u8, u8) {
        let raw = (b & 127) | ((reg & 1) << 7);
        let operand = if op & 1 == 1 {
            regs.get(raw as usize).copied().unwrap_or(0)
        } else {
            raw
        };
        (usize::from((reg >> 1) & 31), op & 14, operand)
    }

    fn eval_conditions(
        r8: bool,
        flags: &[u8; 128],
        regs: &[u8; 26],
        data: &[u8],
        pos: &mut usize,
    ) -> bool {
        while *pos < data.len() {
            let b0 = data[*pos];
            if b0 == 0xA3 || b0 == 0xA4 {
                return false;
            }
            let group = b0 & 0xF0;
            if group == 0x00 {
                let Some(&b1) = data.get(*pos + 1) else {
                    return false;
                };
                *pos += 2;
                let (idx, expect) = decode_flag_token(b0, b1);
                if Self::flag(flags, idx) != expect {
                    return false;
                }
            } else if group == 0x10 {
                let Some(&b1) = data.get(*pos + 1) else {
                    return false;
                };
                *pos += 2;
                if r8 {
                    let Some(&b2) = data.get(*pos) else {
                        return false;
                    };
                    *pos += 1;
                    let (reg, op, val) = Self::r8_register(regs, b0, b1, b2);
                    let Some(&cur) = regs.get(reg) else {
                        return false;
                    };
                    if !match op {
                        0 => cur == val,
                        2 => cur >= val,
                        4 => cur <= val,
                        _ => cur != val,
                    } {
                        return false;
                    }
                    continue;
                }
                let (reg, op, val) = decode_reg_token(b0, b1);
                let cur = regs.get(reg).copied().unwrap_or(0) & 15;
                let ok = match op {
                    RegOp::Add => cur >= val,
                    RegOp::Sub => cur <= val,
                    RegOp::Set => cur == val,
                };
                if !ok {
                    return false;
                }
            } else {
                return true;
            }
        }
        false
    }

    fn step_effect(&mut self, now_ms: u64, skip: bool) -> bool {
        let Some(mut eff) = self.effect.take() else {
            return false;
        };
        match &mut eff {
            ActiveEffect::Palette { frames, start } => {
                let i = (now_ms.saturating_sub(*start) / 16) as usize;
                let done = skip || i >= frames.len() - 1;
                self.page.palette = frames[if done { frames.len() - 1 } else { i }];
                self.graphics_dirty = true;
                self.frame_dirty = true;
                if !done {
                    self.effect = Some(eff)
                }
                !done
            }
            ActiveEffect::Fade {
                from,
                to,
                step_ms,
                next_ms,
            } => {
                if skip || *from == *to {
                    self.page.brightness = *to;
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                    return false;
                }
                while now_ms >= *next_ms {
                    if *from < *to {
                        *from += 1;
                    } else {
                        *from -= 1;
                    }
                    self.page.brightness = *from;
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                    if *from == *to {
                        return false;
                    }
                    *next_ms = next_ms.saturating_add((*step_ms).max(1));
                }
                self.effect = Some(eff);
                true
            }
            ActiveEffect::ScrollReveal {
                image,
                x,
                y,
                w,
                h,
                dir,
                progress,
                step_px,
                step_ms,
                next_ms,
            } => {
                let limit = if *dir <= 1 { *h } else { *w };
                if skip {
                    let img = image.clone();
                    self.blit_gpc_region(&img, *x, *y, *x + *w - 1, *y + *h - 1);
                    return false;
                }
                while now_ms >= *next_ms {
                    *progress = (*progress + (*step_px).max(1)).min(limit);
                    let img = image.clone();
                    match *dir {
                        0 => self.blit_gpc_region(&img, *x, *y, *x + *w - 1, *y + *progress - 1),
                        1 => self.blit_gpc_region(
                            &img,
                            *x,
                            *y + *h - *progress,
                            *x + *w - 1,
                            *y + *h - 1,
                        ),
                        2 => self.blit_gpc_region(&img, *x, *y, *x + *progress - 1, *y + *h - 1),
                        _ => self.blit_gpc_region(
                            &img,
                            *x + *w - *progress,
                            *y,
                            *x + *w - 1,
                            *y + *h - 1,
                        ),
                    }
                    if *progress >= limit {
                        return false;
                    }
                    *next_ms = next_ms.saturating_add((*step_ms).max(1));
                }
                self.effect = Some(eff);
                true
            }
            ActiveEffect::AppearReveal {
                image,
                x,
                y,
                w,
                h,
                step,
                progress,
                step_ms,
                next_ms,
            } => {
                let total = (*step).max(1);
                if skip {
                    let img = image.clone();
                    self.blit_gpc_region(&img, *x, *y, *x + *w - 1, *y + *h - 1);
                    return false;
                }
                while now_ms >= *next_ms {
                    *progress += 1;
                    if *progress >= total {
                        let img = image.clone();
                        self.blit_gpc_region(&img, *x, *y, *x + *w - 1, *y + *h - 1);
                        return false;
                    }
                    // Reveal evenly spaced horizontal bands per step.
                    let img = image.clone();
                    let band_y = *y + (*progress - 1);
                    let mut yy = band_y;
                    while yy < *y + *h {
                        self.blit_gpc_region(&img, *x, yy, *x + *w - 1, yy);
                        yy += total;
                    }
                    *next_ms = next_ms.saturating_add((*step_ms).max(1));
                }
                self.effect = Some(eff);
                true
            }
            ActiveEffect::WhiteFlash { until_ms } => {
                if skip || now_ms >= *until_ms {
                    self.page.white_flash = false;
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                    return false;
                }
                self.page.white_flash = true;
                self.effect = Some(eff);
                true
            }
        }
    }

    fn handle_menu_input(&mut self, input: VmInput) -> bool {
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        let count = menu.items.len();
        if count == 0 {
            self.set_reg(18, 0); // REG[S]
            self.menu = None;
            return true;
        }
        let previous = menu.selected;
        let pointer = (input.pointer_x, input.pointer_y);
        let moved = self.pointer.replace(pointer) != Some(pointer);
        // A stationary pointer must not undo keyboard navigation.
        for (idx, item) in menu.items.iter().enumerate() {
            let x0 = i32::from(item.x);
            let y0 = i32::from(item.y);
            let x1 = x0 + i32::from(item.width);
            let y1 = y0 + i32::from(item.height);
            if (moved || input.click_left)
                && input.pointer_x >= x0
                && input.pointer_x < x1
                && input.pointer_y >= y0
                && input.pointer_y < y1
            {
                menu.selected = idx;
                if input.click_left {
                    let id = item.id;
                    self.finish_menu(Some(id));
                    return true;
                }
            }
        }
        if input.cancel || input.click_right {
            if menu.allow_cancel {
                self.finish_menu(None);
                return true;
            }
        }
        if input.down {
            let step = usize::from(menu.step_x.max(1));
            menu.selected = (menu.selected + step) % count;
        } else if input.up {
            let step = usize::from(menu.step_x.max(1));
            menu.selected = if menu.selected >= step {
                menu.selected - step
            } else {
                count - 1
            };
        } else if input.left {
            let step = usize::from(menu.step_y.max(1));
            if menu.selected >= step {
                menu.selected -= step;
            }
        } else if input.right {
            let step = usize::from(menu.step_y.max(1));
            if menu.selected + step < count {
                menu.selected += step;
            }
        }
        self.frame_dirty |= previous != menu.selected;
        if input.confirm {
            let id = menu.items[menu.selected].id;
            self.finish_menu(Some(id));
            return true;
        }
        false
    }

    fn finish_menu(&mut self, chosen: Option<u8>) {
        self.menu = None;
        self.frame_dirty = true;
        if let Some(mut state) = self.hotspot_loop.take() {
            if let Some(parent) = state.parent.take() {
                if let Some(child) = chosen {
                    // AF tests V for the command and N for the subcommand.
                    self.set_reg(21, parent);
                    self.set_reg(13, child);
                    self.set_reg(18, child);
                    return;
                }
                self.menu = Some(state.main.clone());
            } else if let Some(parent) = chosen {
                state.main.selected = state
                    .main
                    .items
                    .iter()
                    .position(|i| i.id == parent)
                    .unwrap_or(0);
                state.parent = Some(parent);
                let items = state.children[usize::from(parent)].clone();
                self.menu = Some(ActiveMenu {
                    items,
                    selected: 0,
                    allow_cancel: true,
                    ..state.main.clone()
                });
            }
            self.hotspot_loop = Some(state);
        } else if let Some(id) = chosen {
            self.set_reg(18, id);
        }
    }

    // AD uses A4-separated labels. AE pairs each top-level label with a
    // nested A0 ... A1 list. Conditions hide entries without renumbering them.
    fn read_menu(&mut self, nested: bool) -> Result<Flow, String> {
        let mut positions = Vec::new();
        while let Some(col) = self.read_num() {
            positions.push((
                col.min(79),
                self.read_num().unwrap_or(self.cursor_y).min(399),
            ));
        }
        let (x, y) = positions
            .first()
            .copied()
            .unwrap_or((self.window.col_left, self.window.y_top));
        let frame = self.stack.last_mut().unwrap();
        let data = &frame.bytes;
        let mut pos = frame.pc;
        if data.get(pos) != Some(&0xa2) {
            return Err(format!("expected menu at {pos:x}"));
        }
        pos += 1;
        let mut items = Vec::new();
        let mut children = Vec::new();
        let label = |pos: &mut usize, id, row: usize| -> Result<Option<MenuItem>, String> {
            let mut cond = *pos;
            let visible = Self::eval_conditions(self.r8, &self.flags, &self.regs, data, &mut cond);
            let mut text = String::new();
            while let Some(&b) = data.get(*pos) {
                if matches!(b, 0xa0 | 0xa1 | 0xa3 | 0xa4) {
                    break;
                }
                match b {
                    0x21 => {
                        *pos += 1;
                        text.push_str(&read_cstr(data, pos));
                    }
                    _ if is_sjis_lead(b) => {
                        let trail = *data.get(*pos + 1).ok_or("short menu character")?;
                        *pos += 2;
                        if [b, trail] != [0x81, 0x97] {
                            text.push_str(&decode_sjis_pair(b, trail));
                        }
                    }
                    _ => {
                        if let Some(ch) = decode_hira_byte(b) {
                            text.push(ch);
                        }
                        script::skip_token_for(self.r8, data, pos);
                    }
                }
            }
            let (col, py) = positions
                .get(row)
                .copied()
                .unwrap_or((x, y.saturating_add(20 * row as u16)));
            let width = (text.chars().count().clamp(4, 80) * 16) as u16;
            Ok(visible.then_some(MenuItem {
                id,
                text,
                x: col * 8,
                y: py,
                width,
                height: 18,
            }))
        };
        for id in 0..=255u8 {
            let item = label(&mut pos, id, items.len())?;
            let mut enabled = true;
            if nested {
                if data.get(pos) != Some(&0xa0) {
                    return Err(format!("expected submenu at {pos:x}"));
                }
                pos += 1;
                let mut list = Vec::new();
                for sub in 0..=255u8 {
                    if let Some(entry) = label(&mut pos, sub, list.len())? {
                        list.push(entry);
                    }
                    if data.get(pos) != Some(&0xa4) {
                        break;
                    }
                    pos += 1;
                }
                if data.get(pos) != Some(&0xa1) {
                    return Err(format!("unterminated submenu at {pos:x}"));
                }
                pos += 1;
                enabled = !list.is_empty();
                children.push(list);
            }
            if enabled && let Some(item) = item {
                items.push(item);
            }
            match data.get(pos) {
                Some(0xa3) => break,
                Some(0xa4) => pos += 1,
                Some(_) if nested => {}
                _ => return Err(format!("malformed menu at {pos:x}")),
            }
        }
        if data.get(pos) != Some(&0xa3) || items.is_empty() {
            return Err(format!("empty or unterminated menu at {pos:x}"));
        }
        frame.pc = pos + 1;
        let main = ActiveMenu {
            items,
            selected: 0,
            allow_cancel: false,
            step_x: self.menu_step_x,
            step_y: self.menu_step_y,
        };
        self.hotspot_loop = nested.then(|| HotspotState {
            main: main.clone(),
            children,
            parent: None,
        });
        self.menu = Some(main);
        self.frame_dirty = true;
        Ok(Flow::YieldMenu)
    }

    pub fn step(
        &mut self,
        now_ms: u64,
        input: VmInput,
        budget: u32,
        assets: &dyn Adv98vAssets,
        saves: &mut dyn Adv98vSaves,
    ) -> StepOutcome {
        self.now_ms = now_ms;
        self.input = input;
        self.update_cursor();
        self.polled = false;
        if let Some(err) = &self.fault {
            return StepOutcome::Error(err.clone());
        }
        if self.halted {
            return StepOutcome::Halted;
        }

        if let Some(due) = self.char_due.take()
            && due > now_ms
            && !input.confirm
            && !input.click_left
        {
            self.char_due = Some(due);
            return StepOutcome::WaitTimer(due);
        }
        if let Err(e) = self.animate(now_ms) {
            self.fault = Some(e.clone());
            return StepOutcome::Error(e);
        }
        if self.blink.is_some() && !self.advance_blink() {
            return StepOutcome::WaitKey;
        }

        // Advance active visual effect first.
        if self.effect.is_some() {
            let skip = input.confirm || input.click_left;
            if self.step_effect(now_ms, skip) {
                return StepOutcome::WaitTimer(now_ms.saturating_add(16));
            }
        }

        // Handle active timer wait (`0xAB` with 2 args).
        if let Some(deadline) = self.wait_until_ms {
            if now_ms < deadline && !input.confirm && !input.click_left {
                return StepOutcome::WaitTimer(deadline);
            }
            self.wait_until_ms = None;
        }

        if let Some((reg, mode)) = self.hit_wait {
            let x = input.pointer_x;
            let y = input.pointer_y;
            let cancel = input.cancel || input.click_right;
            let value = if cancel {
                0
            } else if (0..640).contains(&x) && (0..400).contains(&y) {
                self.hit_map[(y as usize / 8) * 80 + x as usize / 8]
            } else {
                0
            };
            if (cancel && mode & 1 != 0)
                || (!cancel
                    && (!(input.click_left || input.confirm) || value == 0 && mode & 2 != 0))
            {
                return StepOutcome::WaitKey;
            }
            self.set_reg(reg, value);
            self.hit_wait = None;
        }

        // Handle key wait (`0xAB` or `0x8190`).
        if self.wait_key {
            if !input.confirm && !input.click_left {
                return StepOutcome::WaitKey;
            }
            self.wait_key = false;
            if self.wait_clear_after_key {
                self.wait_clear_after_key = false;
                self.clear_window(self.clear_attr);
            }
        }

        // Handle active menu choice (`0xAD`).
        if self.menu.is_some() {
            if !self.handle_menu_input(input) || self.menu.is_some() {
                return StepOutcome::WaitMenu;
            }
        }

        let mut remaining = budget.max(1);
        while remaining > 0 {
            if let Some(target) = self.pending_chain.take() {
                if let Some(bytes) = assets.read_asset(&target, Some(self.drives[0])) {
                    self.stack.clear();
                    self.hotspot_loop = None;
                    self.menu = None;
                    self.push_script(&target, bytes);
                } else {
                    let msg = format!("cannot open script {target}");
                    self.fault = Some(msg.clone());
                    return StepOutcome::Error(msg);
                }
            }

            if self.stack.is_empty() {
                self.flush_text();
                self.halted = true;
                return StepOutcome::Halted;
            }

            let step_res = self.exec_one(assets, saves);
            self.dispatches += 1;
            remaining -= 1;

            match step_res {
                Ok(Flow::Continue) => {
                    if let Some(due) = self.char_due {
                        self.flush_text();
                        return StepOutcome::WaitTimer(due);
                    }
                }
                Ok(Flow::YieldKey) => {
                    self.flush_text();
                    return StepOutcome::WaitKey;
                }
                Ok(Flow::YieldTimer(deadline)) => {
                    self.flush_text();
                    return StepOutcome::WaitTimer(deadline);
                }
                Ok(Flow::YieldMenu) => {
                    self.flush_text();
                    return StepOutcome::WaitMenu;
                }
                Ok(Flow::EndScript) => {
                    self.stack.pop();
                    if let Some(parent) = self.stack.last() {
                        self.script_name = parent.name.clone();
                    }
                    if self.stack.is_empty() {
                        self.flush_text();
                        self.halted = true;
                        return StepOutcome::Halted;
                    }
                }
                Err(msg) => {
                    self.flush_text();
                    self.fault = Some(msg.clone());
                    return StepOutcome::Error(msg);
                }
            }
        }

        self.flush_text();
        StepOutcome::Running
    }

    fn check_name_macro(&mut self) -> bool {
        if self.name_def.is_empty() {
            return false;
        }
        let Some(frame) = self.stack.last_mut() else {
            return false;
        };
        if frame.bytes.get(frame.pc..frame.pc + 6) == Some(&NAME_MACRO) {
            frame.pc += 6;
            let (s, _, _) = encoding_rs::SHIFT_JIS.decode(&self.name_def);
            let s = s.trim_end_matches('\0').to_string();
            self.emit_str(&s);
            return true;
        }
        false
    }

    fn exec_one(
        &mut self,
        assets: &dyn Adv98vAssets,
        saves: &mut dyn Adv98vSaves,
    ) -> Result<Flow, String> {
        if self.check_name_macro() {
            return Ok(Flow::Continue);
        }

        let (b0, b1) = {
            let frame = self.stack.last_mut().unwrap();
            // Handle active repeat block end (`0xBB`).
            if let Some(&(end_pc, body_pc, left)) = frame.repeats.last()
                && frame.pc >= end_pc
            {
                if left > 1 {
                    frame.repeats.last_mut().unwrap().2 = left - 1;
                    frame.pc = body_pc;
                } else {
                    frame.repeats.pop();
                    frame.pc = end_pc;
                }
                return Ok(Flow::Continue);
            }
            let Some(&b0) = frame.bytes.get(frame.pc) else {
                return Ok(Flow::EndScript);
            };
            let second = frame.bytes.get(frame.pc + 1);
            if second.is_none() && (b0 < 0x20 || is_sjis_lead(b0) || b0 == 0xff) {
                return Err(format!("truncated token at {:x}", frame.pc));
            }
            (b0, second.copied().unwrap_or_default())
        };

        let w = (u16::from(b0) << 8) | u16::from(b1);
        if w == 0xFFFF || w == 0xFFFE {
            let frame = self.stack.last_mut().unwrap();
            if let Some(pc) = frame.dispatch_return.pop() {
                frame.pc = pc;
                return Ok(Flow::Continue);
            }
            frame.pc += 2;
            return Ok(Flow::EndScript);
        }

        // Shift-JIS 2-byte character or special control marker.
        if is_sjis_lead(b0) {
            let frame = self.stack.last_mut().unwrap();
            frame.pc += 2;
            match w {
                0x8197 => return Ok(Flow::Continue), // ＠ NOP
                0x8190 => {
                    // ＄ Wait key then clear window
                    self.wait_key = true;
                    self.wait_clear_after_key = true;
                    return Ok(Flow::YieldKey);
                }
                0x816F => {
                    // ｛ Save inline loop marker
                    let pc = frame.pc;
                    frame.loop_marker = pc;
                    return Ok(Flow::Continue);
                }
                0x8170 => {
                    // ｝ Jump to saved inline loop marker
                    frame.pc = frame.loop_marker;
                    return Ok(Flow::Continue);
                }
                _ => {
                    let s = decode_sjis_pair(b0, b1);
                    for ch in s.chars() {
                        self.emit_char(ch, false);
                    }
                    return Ok(Flow::Continue);
                }
            }
        }

        // Single-byte token.
        self.stack.last_mut().unwrap().pc += 1;

        if b0 == 0x21 {
            // `!` inline NUL-terminated string
            let s = {
                let frame = self.stack.last_mut().unwrap();
                read_cstr(&frame.bytes, &mut frame.pc)
            };
            self.emit_str(&s);
            return Ok(Flow::Continue);
        }

        // 2-byte flag write (`0x00..=0x0F`).
        if (b0 & 0xF0) == 0x00 {
            self.stack.last_mut().unwrap().pc += 1;
            let (idx, set) = decode_flag_token(b0, b1);
            self.set_flag(idx, set);
            return Ok(Flow::Continue);
        }

        // 2-byte register write (`0x10..=0x1F`).
        if (b0 & 0xF0) == 0x10 {
            self.stack.last_mut().unwrap().pc += 1;
            if self.r8 {
                let f = self.stack.last_mut().unwrap();
                let b2 = *f.bytes.get(f.pc).ok_or("short R8 register operand")?;
                f.pc += 1;
                let (reg, op, val) = Self::r8_register(&self.regs, b0, b1, b2);
                let r = self.regs.get_mut(reg).ok_or("invalid R8 register")?;
                *r = match op {
                    2 => r.saturating_add(val),
                    4 => r.saturating_sub(val),
                    _ => val,
                };
                return Ok(Flow::Continue);
            }
            let (reg, op, val) = decode_reg_token(b0, b1);
            let cur = self.get_reg(reg);
            let next = match op {
                RegOp::Add => cur.wrapping_add(val) & 0x0F,
                RegOp::Sub => cur.wrapping_sub(val) & 0x0F,
                RegOp::Set => val & 0x0F,
            };
            self.set_reg(reg, next);
            return Ok(Flow::Continue);
        }

        if b0 == 0xA5 {
            self.newline();
            return Ok(Flow::Continue);
        }

        // Compressed single-byte Hiragana (`0x2D..=0x7F`).
        if let Some(ch) = decode_hira_byte(b0) {
            self.emit_char(ch, false);
            return Ok(Flow::Continue);
        }

        if b0 == 0xA4 {
            // Finishing a selected case skips all its siblings, including
            // their nested expressions. A3 itself is a normal join point.
            let frame = self.stack.last_mut().unwrap();
            skip_balanced_for(self.r8, &frame.bytes, &mut frame.pc, 0xa2, 0xa3);
            return Ok(Flow::Continue);
        }
        if matches!(b0, 0xa2 | 0xa3) {
            return Ok(Flow::Continue);
        }

        if (0xA6..=0xD8).contains(&b0) {
            return self.exec_opcode(b0, assets, saves);
        }

        Err(format!(
            "unexpected byte 0x{b0:02X} at {}:{:x}",
            self.script_name,
            self.stack.last().unwrap().pc - 1
        ))
    }

    fn read_num(&mut self) -> Option<u16> {
        let frame = self.stack.last_mut()?;
        read_num(&frame.bytes, &mut frame.pc)
    }

    fn read_qstr(&mut self) -> Option<String> {
        let frame = self.stack.last_mut()?;
        if frame.bytes.get(frame.pc) != Some(&b'"') {
            return None;
        }
        frame.pc += 1;
        Some(read_quoted_str(&frame.bytes, &mut frame.pc))
    }

    fn exec_opcode(
        &mut self,
        op: u8,
        assets: &dyn Adv98vAssets,
        saves: &mut dyn Adv98vSaves,
    ) -> Result<Flow, String> {
        match op {
            0xA6 => {
                // WINDOW(x1, y1, x2, y2)
                let x1 = self.read_num().unwrap_or(0);
                let y1 = self.read_num().unwrap_or(0);
                let x2 = self.read_num().unwrap_or(79);
                let y2 = self.read_num().unwrap_or(399);
                self.window = TextWindow {
                    col_left: x1.min(79),
                    y_top: y1.min(399),
                    col_right: x2.min(79),
                    y_bottom: y2.min(399),
                };
                self.cursor_col = self.window.col_left;
                self.cursor_y = self.window.y_top;
            }
            0xA7 => {
                // LOCATE(col, y)
                self.flush_text();
                self.cursor_col = self.read_num().unwrap_or(0).min(79);
                self.cursor_y = self.read_num().unwrap_or(0).min(399);
            }
            0xA8 => {
                // COLOR(fg[, bg[, clear_attr]])
                self.ink = self.read_num().unwrap_or(15) as u8;
                self.text_color = self.ink & 15;
                if let Some(bg) = self.read_num() {
                    self.text_bg = bg as u8 & 0x0F;
                    if let Some(cl) = self.read_num() {
                        self.clear_attr = cl as u8 & 0x0F;
                        if self.r8 {
                            self.read_num();
                        }
                    }
                }
            }
            0xA9 => {
                // F6:07 and F6:08 are separate character and effect delays.
                self.char_delay = self.read_num().unwrap_or(0);
                if let Some(extra) = self.read_num() {
                    self.char_delay = self.char_delay.saturating_add(extra);
                }
            }
            0xAA => {
                // CLS([attr])
                let attr = self.read_num().map_or(self.clear_attr, |v| v as u8);
                self.clear_window(attr);
            }
            0xAB => {
                // WAIT([ticks[, mode]])
                let ticks = self.read_num();
                if let Some(t) = ticks {
                    let _mode = self.read_num();
                    if t == 0 {
                        self.wait_key = true;
                        self.wait_clear_after_key = false;
                        return Ok(Flow::YieldKey);
                    }
                    let ms = u64::from(t).saturating_mul(20);
                    let deadline = self.now_ms.saturating_add(ms);
                    self.wait_until_ms = Some(deadline);
                    return Ok(Flow::YieldTimer(deadline));
                } else {
                    self.wait_key = true;
                    self.wait_clear_after_key = false;
                    return Ok(Flow::YieldKey);
                }
            }
            0xAC => {
                // SPEED([speed[, extra]])
                if let Some(s) = self.read_num() {
                    self.text_speed = s;
                    let _extra = self.read_num();
                }
            }
            0xAD | 0xAE => return self.read_menu(op == 0xae),
            0xAF => {
                // AF dispatches a subroutine in the FFFF-separated table.
                // Its terminator resumes the caller (usually the loop end).
                let frame = self.stack.last_mut().unwrap();
                // AF calls the first matching record and always returns
                // to its caller. A record may dispatch another record.
                let mut pos = frame.pc;
                while pos + 1 < frame.bytes.len() {
                    let Some(delta) = frame.bytes[pos..]
                        .windows(2)
                        .position(|s| s == [255, 255] || s == [255, 254])
                    else {
                        break;
                    };
                    pos += delta + 2;
                    if frame.bytes[pos - 1] == 254 {
                        break;
                    }
                    let mut pc = pos;
                    if Self::eval_conditions(
                        self.r8,
                        &self.flags,
                        &self.regs,
                        &frame.bytes,
                        &mut pc,
                    ) {
                        if frame.dispatch_return.len() >= MAX_CALL_DEPTH {
                            return Err("AF nesting too deep".into());
                        }
                        frame.dispatch_return.push(frame.pc);
                        frame.pc = pc;
                        break;
                    }
                }
            }
            0xB0 => {
                // EXEC("cmd args"[, addr[, addr2]])
                let cmd = self.read_qstr().unwrap_or_default();
                let _a1 = self.read_num();
                let _a2 = self.read_num();
                self.exec_external_cmd(&cmd, assets);
                if self.effect.is_some() {
                    return Ok(Flow::YieldTimer(self.now_ms.saturating_add(16)));
                }
            }
            0xB1 => {
                // CHAIN("file.mes")
                if let Some(target) = self.read_qstr() {
                    self.pending_chain = Some(target);
                }
            }
            0xB2 => {
                // BRANCH_RAND { opt | opt | ... }
                self.rng_state = self
                    .rng_state
                    .wrapping_mul(1_103_515_245)
                    .wrapping_add(12_345);
                let pick = ((self.rng_state >> 3) & 15) as usize;
                self.select_branch_by_index(pick);
            }
            0xB3 => {
                // BRANCH_NEXT { opt | opt | ... }
                self.next_branch = (self.next_branch + 1) & 15;
                self.select_branch_by_index(self.next_branch);
            }
            0xB4 => {
                // SWITCH_REG letter { case0 | case1 | ... }
                let reg_idx = {
                    let frame = self.stack.last_mut().unwrap();
                    let ch = *frame.bytes.get(frame.pc).unwrap_or(&b'A');
                    frame.pc = (frame.pc + 1).min(frame.bytes.len());
                    ch.to_ascii_uppercase().wrapping_sub(b'A') as usize
                };
                let val = usize::from(self.get_reg(reg_idx));
                self.select_branch_by_index(val);
            }
            0xB5 => {
                // SWITCH_FLAG flag_num { off | on }
                let flag_num = self.read_num().unwrap_or(0) as usize;
                let idx = usize::from(self.get_flag(flag_num.wrapping_add(1)));
                self.select_branch_by_index(idx);
            }
            0xB6 => {
                // LOAD_OR_QUERY
                let is_str =
                    self.stack.last().and_then(|f| f.bytes.get(f.pc)).copied() == Some(b'"');
                if is_str {
                    let file = self.read_qstr().unwrap_or_default();
                    let raw = assets
                        .read_asset(&file, None)
                        .ok_or_else(|| format!("missing hit map {file}"))?;
                    if raw.len() < 5 || raw[0] != 0 {
                        return Err("invalid hit map".into());
                    }
                    let [x, y, w, h] = [raw[1], raw[2], raw[3], raw[4]].map(usize::from);
                    if x + w > 80 || y + h > 50 || raw.len() < 5 + (w * h).div_ceil(2) {
                        return Err("invalid hit map bounds".into());
                    }
                    self.hit_map.fill(0);
                    for i in 0..w * h {
                        let pair = raw[5 + i / 2];
                        self.hit_map[(y + i / w) * 80 + x + i % w] =
                            if i % 2 == 0 { pair >> 4 } else { pair & 15 };
                    }
                } else {
                    let reg_idx = {
                        let frame = self.stack.last_mut().unwrap();
                        let b = *frame.bytes.get(frame.pc).unwrap_or(&1);
                        frame.pc = (frame.pc + 1).min(frame.bytes.len());
                        ((b & 0x1F) as usize).saturating_sub(1)
                    };
                    let mode = self.read_num().unwrap_or(0) as u8 & 3;
                    self.hit_wait = Some((reg_idx, mode));
                    return Ok(Flow::YieldKey);
                }
            }
            0xB7 => {
                // SCREEN(mode[, show[, clear]])
                self.screen_mode = self.read_num().unwrap_or(3);
                if let Some(hide) = self.read_num() {
                    self.text_visible = hide == 0;
                    self.read_num();
                } else {
                    self.text_visible = true;
                }
                self.graphics_dirty = true;
                self.frame_dirty = true;
            }
            0xB8 => {
                let direction = self.read_num().unwrap_or(0);
                let count = self.read_num().unwrap_or(1);
                self.scroll_window(direction, count);
            }
            0xB9 => {
                // MACRO_DEF(idx) { body }
                let idx = self.read_num().unwrap_or(0) as usize;
                let frame = self.stack.last_mut().unwrap();
                if frame.bytes.get(frame.pc) == Some(&0xA2) {
                    frame.pc += 1;
                    let start = frame.pc;
                    skip_balanced_for(self.r8, &frame.bytes, &mut frame.pc, 0xA2, 0xA3);
                    let end = frame.pc.saturating_sub(1);
                    if end < start || frame.bytes.get(end) != Some(&0xa3) {
                        return Err("unterminated macro body".into());
                    }
                    let body = frame.bytes[start..end].to_vec();
                    if idx < self.macros.len() {
                        self.macros[idx] = body;
                    }
                }
            }
            0xBA => {
                // MACRO_CALL(idx)
                let idx = self.read_num().unwrap_or(0) as usize;
                if let Some(body) = self.macros.get(idx).cloned()
                    && !body.is_empty()
                    && self.stack.len() < MAX_CALL_DEPTH
                {
                    self.push_script(&format!("<macro {idx}>"), body);
                }
            }
            0xBB => {
                // REPEAT(count) { body }
                let count = self.read_num().unwrap_or(0) as usize;
                let frame = self.stack.last_mut().unwrap();
                if frame.bytes.get(frame.pc) == Some(&0xA2) {
                    frame.pc += 1;
                    let body_pc = frame.pc;
                    let mut end_pc = body_pc;
                    skip_balanced_for(self.r8, &frame.bytes, &mut end_pc, 0xA2, 0xA3);
                    if count == 0 {
                        frame.pc = end_pc;
                    } else {
                        frame
                            .repeats
                            .push((end_pc.saturating_sub(1), body_pc, count));
                    }
                }
            }
            0xBC => {
                // IF { cond body | cond body | ... }
                let frame = self.stack.last_mut().unwrap();
                if frame.bytes.get(frame.pc) == Some(&0xA2) {
                    frame.pc += 1;
                    let mut guard = 0usize;
                    while guard < MAX_LOOP_ITERS {
                        guard += 1;
                        let mut test_pc = frame.pc;
                        let matched = Self::eval_conditions(
                            self.r8,
                            &self.flags,
                            &self.regs,
                            &frame.bytes,
                            &mut test_pc,
                        );
                        if matched {
                            frame.pc = test_pc;
                            break;
                        }
                        if skip_branch_item_for(self.r8, &frame.bytes, &mut frame.pc) {
                            break;
                        }
                    }
                }
            }
            0xBD => {
                // SKIP_IF { ... }
                let frame = self.stack.last_mut().unwrap();
                if frame.bytes.get(frame.pc) == Some(&0xA2) {
                    frame.pc += 1;
                    skip_balanced_for(self.r8, &frame.bytes, &mut frame.pc, 0xA2, 0xA3);
                }
            }
            0xBE => {
                let slot =
                    u8::try_from(self.read_num().unwrap_or(0)).map_err(|_| "invalid FLAG slot")?;
                // The three populated 1.70.47 disk records have a CP932
                // scenario path at 9A, a disk selector at FE and FF validity.
                let mut buf = [0u8; 256];
                buf[..128].copy_from_slice(&self.flags);
                buf[128..154].copy_from_slice(&self.regs);
                let name = &self
                    .stack
                    .iter()
                    .rev()
                    .find(|f| !f.name.starts_with('<'))
                    .ok_or("no active scenario")?
                    .name;
                let (encoded, _, bad) = encoding_rs::SHIFT_JIS.encode(name);
                if bad || encoded.len() >= 99 {
                    return Err("invalid FLAG scenario name".into());
                }
                buf[154..154 + encoded.len()].copy_from_slice(&encoded);
                buf[253..255].copy_from_slice(&self.drives);
                buf[255] = 0xff;
                saves.write_flag(slot, &buf)?;
            }
            0xBF => {
                let slot =
                    u8::try_from(self.read_num().unwrap_or(0)).map_err(|_| "invalid FLAG slot")?;
                let mask = self.read_num().unwrap_or(0);

                let mut buf = saves.read_flag(slot).unwrap_or_default();
                if mask != 0 && (buf.len() != 256 || buf[255] == 0) {
                    buf = vec![0; 256];
                    buf[255] = 255;
                }
                if buf.len() != 256 || buf[255] == 0 {
                    return Err(format!("invalid FLAG{slot}"));
                }
                // Validate the target before publishing state. Loading a
                // slot chains to its scenario rather than falling off SC00.
                if mask == 0 {
                    let raw = buf[154..253].split(|&v| v == 0).next().unwrap_or_default();
                    let name = encoding_rs::SHIFT_JIS
                        .decode_without_bom_handling_and_without_replacement(raw)
                        .ok_or("invalid CP932 in FLAG")?;
                    let target = name.into_owned();
                    if target.is_empty() || assets.read_asset(&target, Some(buf[254])).is_none() {
                        return Err(format!("unavailable FLAG{slot} scenario {target}"));
                    }
                    self.drives.copy_from_slice(&buf[253..255]);
                    self.pending_chain = Some(target);
                }
                if mask == 0 || mask & 1 != 0 {
                    self.flags.copy_from_slice(&buf[..128]);
                }
                if mask == 0 || mask & 2 != 0 {
                    self.regs.copy_from_slice(&buf[128..154]);
                }
            }
            0xC0 => {
                if self.r8
                    && let Some(offset) = self.read_num()
                {
                    let data = self
                        .script_buffer
                        .get(usize::from(offset)..)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!("R8 CALL_MES offset {offset:#x} outside loaded script buffer")
                        })?;
                    if self.stack.len() >= MAX_CALL_DEPTH {
                        return Err("CALL_MES depth exceeded".into());
                    }
                    self.push_script("<buffer>", data[..data.len().min(4096)].to_vec());
                    return Ok(Flow::Continue);
                }
                let name = self.read_qstr().ok_or("missing CALL_MES path")?;
                if self.stack.len() >= MAX_CALL_DEPTH {
                    return Err("MES call depth exceeded".into());
                }
                let bytes = assets
                    .read_asset(&name, Some(self.drives[0]))
                    .ok_or_else(|| format!("missing script {name}"))?;
                if self.r8 {
                    let offset = usize::from(self.read_num().unwrap_or(0));
                    if offset + bytes.len() > 8192 {
                        return Err("R8 script buffer overflow".into());
                    }
                    self.script_buffer.resize(8192, 0);
                    self.script_buffer[offset..offset + bytes.len()].copy_from_slice(&bytes);
                } else {
                    self.push_script(&name, bytes);
                }
            }
            0xC1..=0xC5 => {
                let slot = usize::from(self.read_num().unwrap_or(0));
                if slot >= MAX_GPA_SLOTS {
                    return Err(format!("invalid GPA slot {slot}"));
                }
                match op {
                    0xc1 => {
                        let name = self.read_qstr().ok_or("missing GPA path")?;
                        let bytes = assets
                            .read_asset(&name, Some(self.drives[1]))
                            .ok_or_else(|| format!("missing GPA {name}"))?;
                        self.loaded_gpa[slot] =
                            Some(gpc::decode_gpa(&bytes).map_err(|e| format!("GPA {name}: {e}"))?);
                        self.sequences[slot] = None;
                    }
                    0xc2 => {
                        let f = self.stack.last_mut().unwrap();
                        if f.bytes.get(f.pc) != Some(&0x22) {
                            return Err("missing animation sequence".into());
                        }
                        f.pc += 1;
                        let mut codes = script::read_quoted_bytes(&f.bytes, &mut f.pc);
                        codes.truncate(149);
                        if codes
                            .iter()
                            .any(|b| !matches!(b, b'.' | b' ' | b'~' | b'2' | 0xb1..=0xff))
                        {
                            return Err("unsupported animation sequence token".into());
                        }
                        self.sequences[slot] = (!codes.is_empty()).then_some(Sequence {
                            codes,
                            cursor: 0,
                            due: self.now_ms,
                            pending: 0,
                        });
                        self.reset_animation();
                    }
                    0xc3 => {
                        // INT F3:0C sets the playback counter. The MES
                        // continues while the display interrupt advances it.
                        let count = self.read_num().unwrap_or(0);
                        if let Some(seq) = &mut self.sequences[slot] {
                            seq.pending = count;
                            seq.due = self.now_ms;
                        }
                        self.animate(self.now_ms)?;
                    }
                    0xc4 => {
                        self.reset_animation();
                        let n = usize::from(self.read_num().unwrap_or(0));
                        self.draw_frame(slot, n + 1)?;
                    }
                    _ => {
                        self.animation_color[slot] = self.read_num().unwrap_or(0) as u8;
                        self.reset_animation();
                    }
                }
            }
            0xC6 => {
                // INT F6:0F sets or clears PC-98 semigraphics cells.
                let mut arg = || self.read_num().map(|n| n as u8 as usize).ok_or("short C6");
                let (x, y, r, b, color) = (arg()?, arg()?, arg()?, arg()?, arg()?);
                for row in y..=b.min(99) {
                    for col in x..=r.min(159) {
                        self.blocks[row * 160 + col] = if color < 8 { color as u8 } else { 255 };
                    }
                }
                self.frame_dirty = true;
                self.graphics_dirty = true;
            }
            0xC7 => {
                // CHECK_FLAGS([count])
                let mut count = self.read_num().unwrap_or(10) as u8;
                if count == 0 || count > 10 {
                    count = 10;
                }
                for slot in 0..=count.min(9) {
                    let exists = saves
                        .read_flag(slot)
                        .is_some_and(|b| b.len() == 256 && b[255] == 255);
                    self.set_flag(1001 + usize::from(slot), exists);
                }
            }
            0xC8 => {
                // LOAD_RAW("file"[, addr]) — tracks loaded TCM plugins by address.
                let path = self.read_qstr().unwrap_or_default();
                let addr = self.read_num().unwrap_or(0x0100);
                self.loaded_tcm.insert(addr, path.to_ascii_lowercase());
            }
            0xC9 => {
                // LOAD_GPC("file.gpc")
                if let Some(path) = self.read_qstr() {
                    if let Some(raw) = assets.read_asset(&path, Some(self.drives[0])) {
                        match gpc::decode_gpc(&raw) {
                            Ok(img) => self.loaded_gpc[0] = Some(img),
                            Err(e) => self.warn(format!("GPC {path}: {e}")),
                        }
                    } else {
                        self.warn(format!("missing GPC {path}"));
                    }
                }
            }
            0xCB if self.r8 => match self.read_num().unwrap_or(0) {
                0 | 1 | 6 => {
                    self.read_num();
                }
                2 => {
                    self.read_qstr().ok_or("missing font filename")?;
                }
                3 => self.wait_speed = self.read_num().filter(|&v| v != 0).unwrap_or(0x370),
                4 => self.text_mode = self.read_num().unwrap_or(0),
                5 => {
                    let n = self.read_num().unwrap_or(0);
                    self.menu_flags = match self.read_num().unwrap_or(0) {
                        0 => n,
                        1 => self.menu_flags | n,
                        2 => self.menu_flags & n,
                        3 => self.menu_flags ^ n,
                        _ => self.menu_flags,
                    };
                }
                _ => while self.read_num().is_some() || self.read_qstr().is_some() {},
            },
            0xCA if self.r8 => {
                let frame = self.stack.last_mut().unwrap();
                let idx = frame
                    .bytes
                    .get(frame.pc)
                    .ok_or("short R8 CA")?
                    .wrapping_sub(1)
                    & 31;
                frame.pc += 1;
                let value = self.get_reg(idx as usize);
                let wide = self.read_num().unwrap_or(0) != 0;
                let align = self.read_num().unwrap_or(65535);
                let width = self.read_num().unwrap_or(3);
                let digits = match align {
                    2 | 65535 => value.to_string(),
                    1 => format!("{value:3}"),
                    _ => format!("{value:03}"),
                };
                let skip = if !matches!(align, 2 | 65535) && matches!(width, 1 | 2) {
                    3 - width
                } else {
                    0
                };
                for c in digits.chars().skip(skip as usize) {
                    let ch = if !wide {
                        c
                    } else if c == ' ' {
                        '　'
                    } else {
                        char::from_u32(0xff10 + c as u32 - 48).unwrap()
                    };
                    self.emit_char(ch, !wide)
                }
            }
            0xCA => {
                // SET_WAIT_SPEED([val])
                self.wait_speed = self.read_num().unwrap_or(0x370);
                if self.wait_speed == 0 {
                    self.wait_speed = 0x370;
                }
            }
            0xCB => {
                // SET_TEXT_MODE([val])
                self.text_mode = self.read_num().unwrap_or(0);
            }
            0xCC => {
                // CLEAR_FLAGS([start[, end]])
                if let Some(start) = self.read_num() {
                    let end = self.read_num().unwrap_or(start).min(1023);
                    for i in start..=end {
                        self.set_flag(usize::from(i) + 1, false);
                    }
                } else {
                    self.flags.fill(0);
                }
            }
            0xCD => {
                // CALL_TCM(addr, args...)
                let start = self.stack.last().unwrap().pc - 1;
                let addr = self.read_num().unwrap_or(0x0100);
                let mut nums = Vec::new();
                let mut str_args = Vec::new();
                loop {
                    if let Some(s) = self.read_qstr() {
                        str_args.push(s);
                    } else if let Some(n) = self.read_num() {
                        nums.push(n);
                    } else {
                        break;
                    }
                }
                let plugin = self.loaded_tcm.get(&addr).cloned().unwrap_or_default();
                if plugin.ends_with("blnkcsr2.tcm") {
                    self.begin_blink(&nums, &str_args)?;
                    return Ok(Flow::YieldKey);
                } else if plugin.ends_with("cocktail.tcm") {
                    let data = assets
                        .read_asset(&plugin, None)
                        .ok_or("missing palette program")?;
                    self.start_palette(&data)?;
                    return Ok(Flow::YieldTimer(self.now_ms.saturating_add(32)));
                } else if plugin.ends_with("exreg.tcm") {
                    self.exreg(str_args.first().map_or("", String::as_str), assets, saves)?;
                } else if plugin.ends_with("reclickh.tcm") {
                    if nums.len() >= 3 {
                        if self.polled {
                            self.stack.last_mut().unwrap().pc = start;
                            return Ok(Flow::YieldKey);
                        }
                        self.polled = true;
                        self.set_flag(
                            nums[0] as usize + 1,
                            self.input.click_left || self.input.confirm,
                        );
                        self.set_flag(
                            nums[1] as usize + 1,
                            self.input.click_right || self.input.cancel,
                        );
                        for (name, &offset) in str_args.iter().zip(&nums[2..]) {
                            let path = self
                                .loaded_tcm
                                .get(&offset)
                                .ok_or("RECLICKH missing map address")?;
                            let bytes = assets
                                .read_asset(path, None)
                                .ok_or_else(|| format!("missing map {path}"))?;
                            let value =
                                hit_value(&bytes, self.input.pointer_x, self.input.pointer_y)?;
                            if let Some(ch) = name.bytes().next() {
                                self.set_reg(
                                    ch.to_ascii_uppercase().wrapping_sub(b'A') as usize,
                                    value,
                                );
                            }
                        }
                    } else if nums.first() == Some(&2) {
                        self.polled = false;
                    }
                } else if plugin.ends_with("icon3h.tcm") {
                    match nums.as_slice() {
                        [0, offset, ..] => {
                            self.hover(None);
                            let path = self
                                .loaded_tcm
                                .get(offset)
                                .ok_or("ICON3H missing map address")?;
                            self.icon_enabled.fill(true);
                            self.icons = assets
                                .read_asset(path, None)
                                .ok_or_else(|| format!("missing icons {path}"))?;
                            if self.icons.len() < 510 {
                                return Err(format!("truncated I3H {path}"));
                            }
                        }
                        [1, _, _, _, count, right, inside, ..] => {
                            let (x, y) = (self.input.pointer_x, self.input.pointer_y);
                            let selected = self
                                .icons
                                .chunks_exact(30)
                                .take(16.min(*count as usize))
                                .enumerate()
                                .position(|(idx, row)| {
                                    if !self.icon_enabled[idx] {
                                        return false;
                                    }
                                    let w = |i| i32::from(u16::from_le_bytes([row[i], row[i + 1]]));
                                    w(0) != 65535
                                        && (w(0)..=w(4)).contains(&x)
                                        && (w(2)..=w(6)).contains(&y)
                                });
                            self.hover(selected);
                            self.set_flag(*inside as usize + 1, selected.is_some());
                            let cancel = self.input.cancel || self.input.click_right;
                            self.set_flag(*right as usize + 1, cancel);
                            // ICON3H routes empty space and cancellation through
                            // the seventeenth (default) record, even after an icon hit.
                            let idx = selected.filter(|_| !cancel).unwrap_or(16);
                            if let Some(row) = self.icons.get(idx * 30..idx * 30 + 30) {
                                self.set_reg(
                                    row[20].to_ascii_uppercase().wrapping_sub(b'A') as usize,
                                    row[21],
                                );
                            }
                        }
                        [3] => self.hover(None),
                        [6, enabled @ ..] => {
                            for (r, &on) in self.icon_enabled.iter_mut().zip(enabled) {
                                *r = on != 0
                            }
                        }
                        [9, index, on] => {
                            *self
                                .icon_enabled
                                .get_mut(*index as usize)
                                .ok_or("invalid icon index")? = *on != 0;
                        }
                        [8, address, ..] => {
                            if !self.loaded_tcm.contains_key(address) {
                                return Err("unknown icon cursor".into());
                            }
                        }
                        _ => self.warn(format!("ICON3H method {:?}", nums.first())),
                    }
                } else if plugin.ends_with("mousectr.tcm") {
                    if let [x, y, x2, y2] = nums.as_slice() {
                        self.input.pointer_x = self
                            .input
                            .pointer_x
                            .clamp(i32::from(*x), i32::from((*x2).max(*x)));
                        self.input.pointer_y = self
                            .input
                            .pointer_y
                            .clamp(i32::from(*y), i32::from((*y2).max(*y)));
                    }
                } else if plugin.ends_with("mbuff.tcm") {
                    if let Some(cmd) = str_args.first() {
                        self.buffer_command(cmd, assets)?;
                    }
                } else if plugin.contains("emphatic") {
                    if let Some(text) = str_args.first() {
                        self.flush_text();
                        self.text_draws.push(TextDraw {
                            x: self.cursor_col * 8,
                            y: self.cursor_y,
                            color: 15,
                            text: text.clone(),
                            emphasized: true,
                        });
                        self.graphics_dirty = true;
                        self.frame_dirty = true;
                    }
                } else if plugin.contains("whiteh") {
                    self.page.white_flash = true;
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                    self.effect = Some(ActiveEffect::WhiteFlash {
                        until_ms: self.now_ms.saturating_add(250),
                    });
                    return Ok(Flow::YieldTimer(self.now_ms.saturating_add(250)));
                } else if !self.extension(&plugin, &nums, &str_args, assets, saves)? {
                    self.warn(format!("unknown TCM plugin '{plugin}' at 0x{addr:04X}"));
                }
            }
            0xCE => {
                // SET_DRIVE(idx, drive_num)
                let idx = (self.read_num().unwrap_or(0) & 1) as usize;
                let drv = self.read_num().unwrap_or(0) as u8;
                self.drives[idx] = drv;
            }
            0xCF => {
                // INT F3:01. Explicit x is a byte column, unlike the GPC
                // header. Mask, palette and ACTE's access page are independent.
                let masked = self.read_num().unwrap_or(0) != 0;
                let palette = self.read_num().unwrap_or(3) & 3;
                let ox = self.read_num();
                let oy = self.read_num();
                if let Some(img) = &self.loaded_gpc[0] {
                    let (x, y) = match (ox, oy) {
                        (Some(x), Some(y)) => (x.saturating_mul(8), y),
                        _ => (img.x, img.y),
                    };
                    if palette != 0 {
                        self.page.palette = img.palette;
                    }
                    let target = if self.access_back {
                        &mut self.back
                    } else {
                        &mut self.page
                    };
                    target.blit(
                        &img.pixels,
                        [x, y, img.width, img.height],
                        [0, 0, 639, 399],
                        masked,
                    );
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                }
            }
            0xD0 => {
                // SOUND: `se "file"` | `se n` | `"file.uso"` | `0..3 [speed]`
                let is_se = {
                    let frame = self.stack.last().unwrap();
                    frame
                        .bytes
                        .get(frame.pc..frame.pc + 2)
                        .is_some_and(|s| (s[0] | 0x20) == b's' && (s[1] | 0x20) == b'e')
                };
                if is_se {
                    {
                        let frame = self.stack.last_mut().unwrap();
                        frame.pc += 2;
                        while frame.bytes.get(frame.pc) == Some(&b' ') {
                            frame.pc += 1;
                        }
                    }
                    if let Some(path) = self.read_qstr() {
                        if let Some(raw) = assets.read_asset(&path, Some(self.drives[0])) {
                            match uso::parse_se_bank(&raw) {
                                Ok(bank) => {
                                    // Each entry starts with two driver priority bytes.
                                    self.effects = bank
                                        .entries
                                        .iter()
                                        .map(|e| Arc::from(e.get(2..).unwrap_or_default()))
                                        .collect();
                                    self.last_se_bank = Some(path);
                                }
                                Err(e) => self.warn(format!("SE bank {path}: {e}")),
                            }
                        }
                    } else {
                        let id = self.read_num().ok_or("missing SE index")?;
                        if let Some(data) =
                            self.effects.get(usize::from(id)).filter(|b| !b.is_empty())
                        {
                            self.sounds[1] = Some(Sound::Play {
                                data: data.clone(),
                                fade_ms: 0,
                            });
                        } else {
                            self.warn(format!("SE index {id} unavailable"));
                        }
                    }
                } else if let Some(path) = self.read_qstr() {
                    if let Some(raw) = assets.read_asset(&path, Some(self.drives[0])) {
                        match uso::parse_uso(&raw) {
                            Ok(_uso) => {
                                self.music = Some((path, Arc::from(raw)));
                                self.current_bgm = None;
                                self.sounds[0] = Some(Sound::Stop { fade_ms: 0 });
                            }
                            Err(e) => self.warn(format!("USO {path}: {e}")),
                        }
                    }
                } else {
                    let cmd = self.read_num().unwrap_or(0);
                    let fade_ms = if matches!(cmd, 2 | 3) {
                        u32::from(self.read_num().unwrap_or(1)) * 16
                    } else {
                        0
                    };
                    match cmd {
                        0 | 2 => {
                            self.current_bgm = None;
                            self.sounds[0] = Some(Sound::Stop { fade_ms });
                        }
                        1 | 3 => {
                            if let Some((path, data)) = &self.music {
                                self.current_bgm = Some(path.clone());
                                self.sounds[0] = Some(Sound::Play {
                                    data: data.clone(),
                                    fade_ms,
                                });
                            }
                        }
                        _ => self.warn(format!("unknown SOUND command {cmd}")),
                    }
                }
            }
            0xD1 => {
                // FADE(mode[, speed])
                let mode = self.read_num().unwrap_or(0);
                let speed = self.read_num().unwrap_or(1);
                let target = match mode {
                    0 => 0u8,
                    1 => 15u8,
                    2 => self.read_num().unwrap_or(15).min(15) as u8,
                    _ => 15u8,
                };
                if speed == 0 || self.page.brightness == target {
                    self.page.brightness = target;
                    self.graphics_dirty = true;
                    self.frame_dirty = true;
                } else {
                    let step_ms = u64::from(speed).saturating_mul(25).max(16);
                    self.effect = Some(ActiveEffect::Fade {
                        from: self.page.brightness,
                        to: target,
                        step_ms,
                        next_ms: self.now_ms.saturating_add(step_ms),
                    });
                    return Ok(Flow::YieldTimer(self.now_ms.saturating_add(step_ms)));
                }
            }
            0xD2 => {
                // LOAD_NAME_DEF
                if let Some(raw) = saves.read_name_def() {
                    self.name_def = raw.into_iter().take(26).collect();
                }
            }
            0xD3 => {
                // SET_MENU_STEP(dx, dy)
                self.menu_step_x = self.read_num().unwrap_or(1);
                self.menu_step_y = self.read_num().unwrap_or(1);
            }
            0xD5 if self.r8 => {
                // R8 embedded block instruction. Operate on the current VM
                // frame only. Appended DOS machine code is never executed.
                let operand = self.read_num().unwrap_or(0) as u8;
                if operand == 0 {
                    self.set_reg(13, 15)
                } else {
                    let f = self.stack.last_mut().unwrap();
                    for b in &mut f.bytes[f.pc..] {
                        *b = b.rotate_right(4) ^ operand;
                    }
                }
            }
            0xD4 => {
                if self.r8 {
                    self.read_num();
                }
                // RETURN_SCRIPT
                return Ok(Flow::EndScript);
            }
            0xD5..=0xD8 => {
                // Confirmed original no-ops (`ret` at 0xeb74/0xeb75).
            }
            _ => {}
        }
        Ok(Flow::Continue)
    }

    // The common B2..B5 selector at E59A rewinds at the closing delimiter.
    fn select_branch_by_index(&mut self, index: usize) {
        let frame = self.stack.last_mut().unwrap();
        if frame.bytes.get(frame.pc) != Some(&0xA2) {
            return;
        }
        frame.pc += 1;
        let start = frame.pc;
        for _ in 0..index {
            if skip_branch_item_for(self.r8, &frame.bytes, &mut frame.pc) {
                frame.pc = start;
            }
        }
    }

    fn buffer_command(&mut self, cmd: &str, assets: &dyn Adv98vAssets) -> Result<(), String> {
        let (action, args) = cmd.trim().split_once(' ').unwrap_or((cmd, ""));
        let mut iter = args.split(',').map(str::trim);
        let src = iter.next().unwrap_or("");
        let dst = iter.next().unwrap_or("C");
        let key = src.to_ascii_uppercase();
        match action.to_ascii_uppercase().as_str() {
            "INIT" => self.cache.clear(),
            "MODE" => {
                self.cache.clear();
                self.loaded_gpc.fill(None);
            }
            "FREE" => {
                self.cache.remove(&key);
            }
            "COPY" | "LOAD" => {
                let img = if let Some(img) = self.cache.get(&key) {
                    img.clone()
                } else if let Some(data) = assets.read_asset(src, None) {
                    gpc::decode_gpc(&data).map_err(|e| format!("{src}: {e}"))?
                } else {
                    self.warn(format!("MBUFF unavailable {src}"));
                    return Ok(());
                };
                if action.eq_ignore_ascii_case("LOAD") {
                    if self
                        .cache
                        .values()
                        .map(|img| img.pixels.len())
                        .sum::<usize>()
                        + img.pixels.len()
                        <= 16 << 20
                    {
                        self.cache.insert(key, img);
                    }
                } else if matches!(dst.to_ascii_uppercase().as_str(), "C" | "GPC") {
                    self.loaded_gpc[0] = Some(img);
                } else {
                    self.warn(format!("MBUFF target {dst}"))
                }
            }
            _ => self.warn(format!("MBUFF {cmd}")),
        }
        Ok(())
    }

    fn exec_external_cmd(&mut self, cmd_line: &str, assets: &dyn Adv98vAssets) {
        let mut parts = cmd_line.trim().splitn(2, ' ');
        let prog = parts.next().unwrap_or("").to_ascii_lowercase();
        let arg_str = parts.next().unwrap_or("").trim();
        let args: Vec<&str> = arg_str.split(',').map(str::trim).collect();
        let Some(gpc_path) = args.first().copied() else {
            return;
        };
        let Some(raw) = assets.read_asset(gpc_path, Some(self.drives[0])) else {
            self.warn(format!("CMD missing GPC {gpc_path}"));
            return;
        };
        let Ok(img) = gpc::decode_gpc(&raw) else {
            self.warn(format!("CMD invalid GPC {gpc_path}"));
            return;
        };
        let num = |i: usize, def: i32| {
            args.get(i)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(def)
        };
        let x1 = num(1, 0).clamp(0, 79) * 8;
        let y1 = num(2, 0).clamp(0, 399);
        let x2 = (num(3, 79).clamp(0, 79) + 1) * 8;
        let y2 = num(4, 399).clamp(0, 399) + 1;
        let w = (x2 - x1).max(1);
        let h = (y2 - y1).max(1);

        if prog.contains("appearh") {
            let step = num(5, 4).clamp(1, 640);
            self.effect = Some(ActiveEffect::AppearReveal {
                image: img,
                x: x1,
                y: y1,
                w,
                h,
                step,
                progress: 0,
                step_ms: 40,
                next_ms: self.now_ms,
            });
        } else if prog.contains("scrh") {
            let dir = num(5, 0).clamp(0, 3) as u16;
            let step_px = num(7, 4).max(1);
            self.effect = Some(ActiveEffect::ScrollReveal {
                image: img,
                x: x1,
                y: y1,
                w,
                h,
                dir,
                progress: 0,
                step_px,
                step_ms: 16,
                next_ms: self.now_ms,
            });
        } else {
            self.warn(format!("unknown external CMD '{prog}'"));
            self.blit_gpc(&img, true);
        }
    }
}

enum Flow {
    Continue,
    YieldKey,
    YieldTimer(u64),
    YieldMenu,
    EndScript,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfs::{MemoryAssets, MemorySaves};

    #[test]
    fn executes_window_text_flags_and_menu() {
        let mut assets = MemoryAssets::default();
        // FLAG[1] = 1; REG[C] = 2; WINDOW 0,0,79,399; CLS 0; PUTS "Hi"; WAIT; EOF
        assets.insert(
            "mes/test.mes",
            vec![
                0x04, 0x01, // FLAG[1] = 1
                0x10, 0x32, // REG[C] = 2
                0xA6, 0x23, 0x23, 0x28, 0x4F, 0x29, 0x03, 0x0F, // WINDOW 0,0,79,399
                0xAA, 0x23, // CLS 0
                0x21, b'H', b'i', 0x00, // PUTS "Hi"
                0xAB, // WAIT
                0xFF, 0xFE,
            ],
        );
        let mut saves = MemorySaves::default();
        let mut vm = Vm::new();
        vm.boot(&assets, Some("mes/test.mes")).unwrap();
        let out = vm.step(0, VmInput::default(), 64, &assets, &mut saves);
        assert_eq!(out, StepOutcome::WaitKey);
        assert!(vm.get_flag(1));
        assert_eq!(vm.get_reg(2), 2);
        assert_eq!(vm.text_draws.len(), 1);
        assert_eq!(vm.text_draws[0].text, "Hi");
        let out2 = vm.step(
            10,
            VmInput {
                confirm: true,
                ..Default::default()
            },
            64,
            &assets,
            &mut saves,
        );
        assert_eq!(out2, StepOutcome::Halted);
    }

    #[test]
    fn covers_save_load_and_check_flags() {
        let mut assets = MemoryAssets::default();
        assets.insert(
            "mes/save.mes",
            vec![
                0x04, 0x05, // FLAG[5] = 1
                0xBE, 0x24, // SAVE_FLAG(1)
                0xCC, // CLEAR_FLAGS all
                0xC7, 0x28, 0x05, // CHECK_FLAGS(5)
                0xFF, 0xFE,
            ],
        );
        let mut saves = MemorySaves::default();
        let mut vm = Vm::new();
        vm.boot(&assets, Some("mes/save.mes")).unwrap();
        assert_eq!(
            vm.step(0, VmInput::default(), 64, &assets, &mut saves),
            StepOutcome::Halted
        );
        assert!(vm.get_flag(1002));
        assert!(!vm.get_flag(1003));
        assert!(!vm.get_flag(5));
    }
}

#[cfg(test)]
mod behavior {
    use super::*;
    use crate::vfs::{MemoryAssets, MemorySaves};

    fn program(code: &[u8]) -> (Vm, MemoryAssets, MemorySaves) {
        let mut assets = MemoryAssets::default();
        assets.insert("test.mes", code.to_vec());
        let mut vm = Vm::new();
        vm.boot(&assets, Some("test.mes")).unwrap();
        (vm, assets, MemorySaves::default())
    }

    #[test]
    fn random_and_cycling_blocks_always_execute_one_real_case() {
        for opcode in [0xb2, 0xb3] {
            let mut code = Vec::new();
            for _ in 0..24 {
                code.extend([
                    opcode, 0xa2, 0x04, 1, 0xa4, 0x04, 2, 0xa4, 0x04, 3, 0xa3, 0xab,
                ]);
            }
            let (mut vm, assets, mut saves) = program(&code);
            for n in 0..24 {
                vm.flags.fill(0);
                assert_eq!(
                    vm.step(
                        n,
                        VmInput {
                            confirm: true,
                            ..Default::default()
                        },
                        100,
                        &assets,
                        &mut saves
                    ),
                    StepOutcome::WaitKey
                );
                assert_eq!(vm.flags[0].count_ones(), 1);
                if opcode == 0xb3 {
                    assert!(vm.get_flag((((n + 1) & 15) % 3) as usize + 1));
                }
            }
        }
    }

    #[test]
    fn selected_case_skips_siblings_and_keeps_macro_last_opcode() {
        let (mut vm, assets, mut saves) = program(&[
            0xb9, 0x23, 0xa2, 0xab, 0xa3, 0xbc, 0xa2, 0x08, 1, 0x81, 0x97, 0x0c, 2, 0xa4, 0x0c, 3,
            0xa3, 0xba, 0x23, 0x0c, 4, 0xff, 0xfe,
        ]);
        assert_eq!(
            vm.step(1, VmInput::default(), 60, &assets, &mut saves),
            StepOutcome::WaitKey
        );
        assert!(vm.get_flag(2));
        assert!(!vm.get_flag(3) && !vm.get_flag(4));
        assert_eq!(
            vm.step(
                2,
                VmInput {
                    confirm: true,
                    ..Default::default()
                },
                60,
                &assets,
                &mut saves
            ),
            StepOutcome::Halted
        );
        assert!(vm.get_flag(4));
    }

    #[test]
    fn nested_commands_preserve_ids_and_return_to_loop() {
        let (mut vm, assets, mut saves) = program(&[
            0x81, 0x6f, 0xae, 0x24, 0x24, 0xa2, 0x21, b'A', 0, 0xa0, 0x21, b'B', 0, 0xa1, 0x21,
            b'C', 0, 0xa0, 0x0c, 1, 0x21, b'D', 0, 0xa4, 0x21, b'E', 0, 0xa1, 0xa3, 0xaf, 0x81,
            0x70, 0xff, 0xff, 0x19, 0x60, 0x81, 0x97, 0x0c, 2, 0xff, 0xff, 0x19, 0x61, 0x18, 0xe1,
            0x81, 0x97, 0x0c, 3, 0xff, 0xff, 0xff, 0xfe,
        ]);
        let mut tick = |vm: &mut Vm, input| vm.step(10, input, 100, &assets, &mut saves);
        let over_first = VmInput {
            pointer_x: 9,
            pointer_y: 2,
            ..Default::default()
        };
        assert_eq!(tick(&mut vm, over_first), StepOutcome::WaitMenu);
        tick(
            &mut vm,
            VmInput {
                down: true,
                ..over_first
            },
        );
        let enter = VmInput {
            confirm: true,
            ..over_first
        };
        assert_eq!(tick(&mut vm, enter), StepOutcome::WaitMenu);
        assert_eq!(vm.menu.as_ref().unwrap().items[0].id, 1);
        tick(
            &mut vm,
            VmInput {
                cancel: true,
                ..over_first
            },
        );
        assert_eq!(vm.menu.as_ref().unwrap().selected, 1);
        tick(&mut vm, enter);
        assert_eq!(tick(&mut vm, enter), StepOutcome::WaitMenu);
        assert!(vm.get_flag(3) && !vm.get_flag(2));
        assert_eq!(vm.menu.as_ref().unwrap().items.len(), 2);
    }

    #[test]
    fn saving_from_macro_resumes_owning_scenario_after_reboot() {
        let (mut vm, mut assets, mut saves) = program(&[
            0xb9, 0x23, 0xa2, 0xbe, 0x24, 0xa3, 0x0c, 9, 0x11, 0x32, 0xba, 0x23, 0xab,
        ]);
        assert_eq!(
            vm.step(0, VmInput::default(), 60, &assets, &mut saves),
            StepOutcome::WaitKey
        );
        let raw = saves.read_flag(1).unwrap();
        assert_eq!(&raw[154..163], b"test.mes\0");
        assert_eq!(raw[255], 0xff);
        assets.insert("load.mes", vec![0xbf, 0x24]);
        assets.insert("test.mes", vec![0xab]);
        let mut restored = Vm::new();
        restored.boot(&assets, Some("load.mes")).unwrap();
        assert_eq!(
            restored.step(0, VmInput::default(), 60, &assets, &mut saves),
            StepOutcome::WaitKey
        );
        assert_eq!(restored.script_name, "test.mes");
        assert!(restored.get_flag(9));
        assert_eq!(restored.get_reg(18), 2);
    }

    #[test]
    fn animation_holds_and_advances_during_key_wait() {
        let (mut vm, assets, mut saves) = program(&[
            0xc2, 0x23, 0x22, 0xb1, b'.', 0xb2, 0x22, 0xc3, 0x23, 0x24, 0xab,
        ]);
        vm.loaded_gpa[0] = Some(GpaFile {
            frames: [7, 9]
                .map(|color| gpc::GpaFrame {
                    width: 1,
                    height: 1,
                    x: 8,
                    y: 0,
                    interlace: 1,
                    pixels: vec![color],
                })
                .to_vec(),
        });
        for (i, c) in [7, 7, 9].into_iter().enumerate() {
            let state = vm.step(
                i as u64 * FRAME_MS,
                VmInput::default(),
                60,
                &assets,
                &mut saves,
            );
            assert_eq!(vm.page.pixels[8], c);
            assert_eq!(state, StepOutcome::WaitKey);
        }
        vm.draw_frame(0, 3).unwrap();
        assert_eq!(vm.page.pixels[8], 9);
        assert!(vm.warnings.is_empty());
        vm.step(3 * FRAME_MS, VmInput::default(), 60, &assets, &mut saves);
        assert!(vm.next_animation().is_none());
    }

    #[test]
    fn r8_register_width_format_and_saturation() {
        let (mut vm, a, mut s) = program(&[
            0x10, 1, 122, 0x12, 0, 10, 0x11, 2, 0, 0xca, b'B', 0x23, 0x23, 0x26, 0xab,
        ]);
        vm.r8 = true;
        assert_eq!(
            vm.step(0, VmInput::default(), 90, &a, &mut s),
            StepOutcome::WaitKey
        );
        assert_eq!(vm.regs[..2], [255, 255]);
        assert_eq!(vm.text_draws.last().unwrap().text, "255");
    }
    #[test]
    fn hot_map_prevents_outside_click_and_decodes_low_nibble() {
        let (mut vm, mut a, mut s) = program(b"\xb6\"field.clm\"\xb6A\x25\xab");
        a.insert("field.clm", vec![0, 1, 2, 2, 1, 0x35]);
        assert_eq!(
            vm.step(0, VmInput::default(), 10, &a, &mut s),
            StepOutcome::WaitKey
        );
        let click = VmInput {
            click_left: true,
            ..Default::default()
        };
        vm.step(1, click, 10, &a, &mut s);
        assert!(vm.hit_wait.is_some());
        vm.step(
            2,
            VmInput {
                pointer_x: 16,
                pointer_y: 16,
                ..click
            },
            10,
            &a,
            &mut s,
        );
        assert_eq!(vm.regs[0], 5);
        assert!(vm.hit_wait.is_none());
    }
    #[test]
    fn exreg_round_trip_names_flags_and_slots() {
        let (mut vm, a, mut s) = program(&[]);
        vm.r8 = true;
        for cmd in [
            "@0='Test'",
            "@1=@0",
            "@0='Longer name'",
            "$33=254",
            "$33=$33+1",
            "SAVE 'sysini.exr'",
        ] {
            vm.exreg(cmd, &a, &mut s).unwrap();
        }
        assert_eq!(s.sysini.as_ref().unwrap().len(), 2048);
        for cmd in [
            "INIT",
            "LOAD 'sysini.exr'",
            "L=$33",
            "DISP @1",
            "#301=L==255",
        ] {
            vm.exreg(cmd, &a, &mut s).unwrap();
        }
        vm.flush_text();
        assert_eq!(vm.text_draws.last().unwrap().text, "Test");
        assert!(Vm::flag(&vm.flags, 302));
        vm.exreg("#301'=#301:L'=L:#301=0:L=0", &a, &mut s).unwrap();
        assert!(!Vm::flag(&vm.flags, 302));
        assert_eq!(vm.regs[11], 0);
        vm.exreg("#301=#301':L=L'", &a, &mut s).unwrap();
        assert!(Vm::flag(&vm.flags, 302));
        assert_eq!(vm.regs[11], 255);
        vm.regs[0] = 2;
        s.write_flag(1, &[255; 256]).unwrap();
        for (op, target) in [(2, "FLAG1"), (1, "FLAG2")] {
            assert!(
                vm.extension("exsl.tcm", &[op], &["A".into(), target.into()], &a, &mut s)
                    .unwrap()
            );
        }
        assert_eq!(s.read_flag(2), Some(vec![255; 256]));
        assert!(vm.exreg("SAVE '../bad'", &a, &mut s).is_err());
    }
    #[test]
    fn back_page_and_semigraphics_are_independent() {
        let (mut vm, a, mut s) = program(&[
            0xc6, 0x23, 0x23, 0x23, 0x23, 0x25, 0xab, 0xc6, 0x23, 0x23, 0x23, 0x23, 0x28, 8, 0xab,
        ]);
        vm.back.pixels[0] = 1;
        vm.acte("COPY 1 0 0 1 1 1 1 0").unwrap();
        assert_eq!(vm.back.pixels[8], 1);
        assert_eq!(vm.page.pixels[0], 0);
        vm.extension("cappear.tcm", &[0, 0, 1, 0], &[], &a, &mut s)
            .unwrap();
        vm.step(0, VmInput::default(), 10, &a, &mut s);
        assert_eq!(vm.page.pixels[0], 1);
        assert_eq!(vm.page.pixels[8], 1);
        assert_eq!(&vm.render_graphics_rgba()[..3], &[255, 0, 0]);
        vm.step(
            1,
            VmInput {
                confirm: true,
                ..Default::default()
            },
            10,
            &a,
            &mut s,
        );
        assert_eq!(&vm.render_graphics_rgba()[..3], &[0, 0, 255]);
    }
    #[test]
    fn sound_load_play_stop_and_effect_priority_prefix() {
        let (mut vm, mut a, mut s) =
            program(b"\xd0\"a.uso\"\xd0\x24\xd0se\"a.se\"\xd0se\x23\xab\xd0\x23\xab");
        let bytes = vec![
            1, 0, 1, 0, 0, 0, 3, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xb1, 8, 0xff,
        ];
        a.insert("a.uso", bytes.clone());
        let mut bank = vec![1, 0, 6, 0, 29, 0, 20, 0];
        bank.extend(&bytes);
        a.insert("a.se", bank);
        assert_eq!(
            vm.step(0, VmInput::default(), 20, &a, &mut s),
            StepOutcome::WaitKey
        );
        for cmd in &vm.sounds {
            assert!(matches!(cmd,Some(Sound::Play{data,..}) if data.as_ref()==bytes))
        }
        vm.step(
            1,
            VmInput {
                confirm: true,
                ..Default::default()
            },
            20,
            &a,
            &mut s,
        );
        assert!(matches!(vm.sounds[0], Some(Sound::Stop { fade_ms: 0 })));
    }

    #[test]
    fn icon_hover_resets_to_seventeenth_record_outside_hitbox() {
        let code=b"\xc8\"ICON3H.TCM\"\x24\xc8\"MENU.I3H\"\x25\xcd\x24\x23\x25\xcd\x24\x24\x23\x23\x23\x24\x24\x25\xab\xcd\x24\x24\x23\x23\x23\x24\x24\x25\xab";
        let (mut vm, mut a, mut s) = program(code);
        vm.r8 = true;
        let mut icons = vec![0; 510];
        icons[4] = 16;
        icons[6] = 16;
        icons[20..22].copy_from_slice(&[b'Y', 2]);
        icons[500..502].copy_from_slice(&[b'Y', 15]);
        a.insert("menu.i3h", icons);
        assert_eq!(
            vm.step(0, VmInput::default(), 50, &a, &mut s),
            StepOutcome::WaitKey
        );
        assert_eq!(vm.regs[24], 2);
        assert_eq!(vm.hovered, Some(0));
        vm.step(
            1,
            VmInput {
                confirm: true,
                pointer_x: 32,
                ..Default::default()
            },
            50,
            &a,
            &mut s,
        );
        assert_eq!(vm.regs[24], 15);
        assert_eq!(vm.hovered, None);
    }
    #[test]
    fn blink_consumes_click_and_clears_glyph() {
        let (mut vm, a, mut s) = program(&[0xab]);
        vm.begin_blink(&[0, 2, 1, 7, 1, 80], &["!".into()]).unwrap();
        assert_eq!(vm.text_draws.len(), 1);
        assert_eq!(
            vm.step(32, VmInput::default(), 12, &a, &mut s),
            StepOutcome::WaitKey
        );
        assert!(vm.text_draws.is_empty());
        assert_eq!(vm.next_animation(), Some(64));
        vm.step(
            48,
            VmInput {
                click_left: true,
                ..Default::default()
            },
            12,
            &a,
            &mut s,
        );
        assert!(vm.get_flag(81));
        assert!(vm.blink.is_none());
        assert_eq!(vm.next_animation(), None);
    }
    #[test]
    fn scroll_and_clear_clip_to_active_window() {
        let (mut vm, a, mut s) = program(&[
            0xa6, 0x24, 0x23, 0x25, 0x26, 0xb8, 0x23, 0x24, 0xab, 0xaa, 0x26, 0xab,
        ]);
        vm.page.pixels[640..1280].fill(7);
        vm.step(0, VmInput::default(), 30, &a, &mut s);
        assert_eq!(vm.page.pixels[7..10], [0, 7, 7]);
        assert_eq!(vm.page.pixels[23..25], [7, 0]);
        vm.step(
            1,
            VmInput {
                confirm: true,
                ..Default::default()
            },
            30,
            &a,
            &mut s,
        );
        assert_eq!(vm.page.pixels[7..10], [0, 3, 3]);
        assert_eq!(vm.page.pixels[647..650], [7, 3, 3]);
    }
}
