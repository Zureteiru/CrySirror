// SPDX-License-Identifier: MPL-2.0
//! NScripter 2.8x/2.9x Lua extension (`system.lua`, `luasub`, `luacall`, `NS*` API).
//! Runs each `NSCOM_*`/`NSCALL_*` invocation inside a `crysirror-lua` coroutine so
//! waits (`NSUpdate`, `NSSleep`, `NSExec`, async sprite/audio loads) suspend cleanly
//! across frames without blocking the VM or copying full pictures per frame.
use super::*;
use crysirror_lua::{CoStatus, Dialect, Host as LuaHost, Lua, TableRef, Value as LVal};
use native::SPRITE2;
use std::collections::VecDeque;

const NSD_LAYER: u32 = SPRITE + 4000;
const OGG_CHANNEL_BASE: u32 = 300;
const FILE_META_USERDATA_BASE: u32 = 1;
const DEFFONTD_HANDLE: i64 = 1;

// Host function IDs dispatched through `Bridge::call`.
const FN_NS_EXEC: u32 = 1;
const FN_NS_GOTO: u32 = 2;
const FN_NS_GOSUB: u32 = 3;
const FN_NS_RETURN: u32 = 4;
const FN_NS_END: u32 = 5;
const FN_NS_OK_BOX: u32 = 6;
const FN_NS_POP_INT: u32 = 7;
const FN_NS_POP_STR: u32 = 8;
const FN_NS_POP_INT_REF: u32 = 9;
const FN_NS_POP_STR_REF: u32 = 10;
const FN_NS_POP_ID: u32 = 11;
const FN_NS_POP_COMMA: u32 = 12;
const FN_NS_CHECK_COMMA: u32 = 13;
const FN_NS_GET_INT_VALUE: u32 = 14;
const FN_NS_SET_INT_VALUE: u32 = 15;
const FN_NS_GET_STR_VALUE: u32 = 16;
const FN_NS_SET_STR_VALUE: u32 = 17;
const FN_NS_TIMER: u32 = 18;
const FN_NS_UPDATE: u32 = 19;
const FN_NS_SLEEP: u32 = 20;
const FN_NS_GET_CLICK: u32 = 21;
const FN_NS_GET_MOUSE: u32 = 22;
const FN_NS_GET_KEY: u32 = 23;
const FN_NS_GET_SKIP: u32 = 24;
const FN_NS_LUA_ANIM_MODE: u32 = 25;
const FN_NS_LUA_ANIM_INTERVAL: u32 = 26;
const FN_NS_EXEC_ANIMATION: u32 = 27;
const FN_NS_SP_LOAD: u32 = 28;
const FN_NS_SP_MOVE: u32 = 29;
const FN_NS_SP_VISIBLE: u32 = 30;
const FN_NS_SP_CLEAR: u32 = 31;
const FN_NS_SP_GET_POS: u32 = 32;
const FN_NS_SP_GET_INFO: u32 = 33;
const FN_NS_SP_CELL: u32 = 34;
const FN_NS_SP2_LOAD: u32 = 35;
const FN_NS_SP2_MOVE: u32 = 36;
const FN_NS_SP2_VISIBLE: u32 = 37;
const FN_NS_SP2_CLEAR: u32 = 38;
const FN_NS_OGG_LOAD: u32 = 39;
const FN_NS_OGG_VOLUME: u32 = 40;
const FN_NS_OGG_PLAY: u32 = 41;
const FN_NS_OGG_PLAY2: u32 = 42;
const FN_NS_OGG_FADE: u32 = 43;
const FN_NS_OGG_CLOSE: u32 = 44;
const FN_NS_OGG_IS_PLAYING: u32 = 45;
const FN_NS_D_LOAD: u32 = 46;
const FN_NS_D_CALL: u32 = 47;
const FN_NS_D_DLL: u32 = 48;
const FN_NS_D_SP: u32 = 49;
const FN_NS_D_SP2: u32 = 50;
const FN_NS_D_PRESENT: u32 = 51;
const FN_NS_D_PRESENT_RECT: u32 = 52;
const FN_NS_D_SET_SPRITE: u32 = 53;
const FN_NS_D_DELETE: u32 = 54;
const FN_NS_INVALIDATE: u32 = 55;
const FN_NS_GET_FILE_INFO: u32 = 56;
const FN_NS_GET_WINDOW_SIZE: u32 = 57;
const FN_NS_VERSION: u32 = 58;
const FN_NL_DOFILE: u32 = 59;
const FN_NL_BIND: u32 = 60;
const FN_NSUTF_FROM_ANSI: u32 = 61;
const FN_NSUTF_TO_ANSI: u32 = 62;
const FN_NSUTF_UNESCAPE: u32 = 63;
const FN_NSUTF_ESCAPE: u32 = 64;
const FN_NSUTF_VERSION: u32 = 65;
const FN_DPSHADOW_MAKE: u32 = 66;
const FN_DPSHADOW_CONVERT: u32 = 67;
const FN_DPSHADOW_MERGE: u32 = 68;
const FN_IO_OPEN: u32 = 69;
const FN_IO_TYPE: u32 = 70;
const FN_FILE_READ: u32 = 71;
const FN_FILE_SEEK: u32 = 72;
const FN_FILE_WRITE: u32 = 73;
const FN_FILE_FLUSH: u32 = 74;
const FN_FILE_SETVBUF: u32 = 75;
const FN_FILE_CLOSE: u32 = 76;
const FN_OS_REMOVE: u32 = 77;
const FN_OS_RENAME: u32 = 78;
const FN_LOAD_NSUTF: u32 = 79;
const FN_LOAD_DPSHADOW: u32 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LuaFrameKind {
    Init,
    Sub,
    CallText,
    CallAnimation,
    CallLoad,
    CallReset,
    CallEnd,
}

pub(super) struct LuaFrame {
    pub thread_id: u32,
    pub args: Tokens,
    pub resume_values: Vec<LVal>,
    pub pending_exec: VecDeque<String>,
    pub kind: LuaFrameKind,
}

#[derive(Clone, Debug)]
struct OggSlot {
    path: Option<String>,
    gain: f32,
}

#[derive(Clone, Debug)]
enum NsdSlot {
    Image {
        asset: String,
        size: [u32; 2],
    },
    Text {
        width: i32,
        height: i32,
        font_size: u16,
        color: [u8; 4],
        glyphs: Vec<Json>,
    },
}

struct OpenFile {
    data: Option<Vec<u8>>,
    pos: usize,
    closed: bool,
}

pub(super) struct LuaRuntime {
    pub vm: Lua,
    pub stack: Vec<LuaFrame>,
    pub loaded: bool,
    ogg: BTreeMap<u32, OggSlot>,
    nsd: BTreeMap<i32, NsdSlot>,
    nsd_layers: BTreeSet<u32>,
    files: BTreeMap<u32, OpenFile>,
    next_file_id: u32,
    file_meta: TableRef,
    last_okbox: Option<(String, String)>,
    pub latched_click: (bool, bool, i32),
    pub buttons_down: u64,
    pub end_called: bool,
}

impl LuaRuntime {
    fn new(sjis: bool) -> Result<Self> {
        let mut vm = Lua::with_dialect(Dialect::Lua51);
        vm.sjis = sjis;
        let globals: [(&str, u32); 60] = [
            ("NSExec", FN_NS_EXEC),
            ("NSGoto", FN_NS_GOTO),
            ("NSGosub", FN_NS_GOSUB),
            ("NSReturn", FN_NS_RETURN),
            ("NSEnd", FN_NS_END),
            ("NSOkBox", FN_NS_OK_BOX),
            ("NSPopInt", FN_NS_POP_INT),
            ("NSPopStr", FN_NS_POP_STR),
            ("NSPopIntRef", FN_NS_POP_INT_REF),
            ("NSPopStrRef", FN_NS_POP_STR_REF),
            ("NSPopID", FN_NS_POP_ID),
            ("NSPopComma", FN_NS_POP_COMMA),
            ("NSCheckComma", FN_NS_CHECK_COMMA),
            ("NSGetIntValue", FN_NS_GET_INT_VALUE),
            ("NSSetIntValue", FN_NS_SET_INT_VALUE),
            ("NSGetStrValue", FN_NS_GET_STR_VALUE),
            ("NSSetStrValue", FN_NS_SET_STR_VALUE),
            ("NSTimer", FN_NS_TIMER),
            ("NSUpdate", FN_NS_UPDATE),
            ("NSSleep", FN_NS_SLEEP),
            ("NSGetClick", FN_NS_GET_CLICK),
            ("NSGetMouse", FN_NS_GET_MOUSE),
            ("NSGetKey", FN_NS_GET_KEY),
            ("NSGetSkip", FN_NS_GET_SKIP),
            ("NSLuaAnimationMode", FN_NS_LUA_ANIM_MODE),
            ("NSLuaAnimationInterval", FN_NS_LUA_ANIM_INTERVAL),
            ("NSExecAnimation", FN_NS_EXEC_ANIMATION),
            ("NSSpLoad", FN_NS_SP_LOAD),
            ("NSSpMove", FN_NS_SP_MOVE),
            ("NSSpVisible", FN_NS_SP_VISIBLE),
            ("NSSpClear", FN_NS_SP_CLEAR),
            ("NSSpGetPos", FN_NS_SP_GET_POS),
            ("NSSpGetInfo", FN_NS_SP_GET_INFO),
            ("NSSpCell", FN_NS_SP_CELL),
            ("NSSp2Load", FN_NS_SP2_LOAD),
            ("NSSp2Move", FN_NS_SP2_MOVE),
            ("NSSp2Visible", FN_NS_SP2_VISIBLE),
            ("NSSp2Clear", FN_NS_SP2_CLEAR),
            ("NSOggLoad", FN_NS_OGG_LOAD),
            ("NSOggVolume", FN_NS_OGG_VOLUME),
            ("NSOggPlay", FN_NS_OGG_PLAY),
            ("NSOggPlay2", FN_NS_OGG_PLAY2),
            ("NSOggFade", FN_NS_OGG_FADE),
            ("NSOggClose", FN_NS_OGG_CLOSE),
            ("NSOggIsPlaying", FN_NS_OGG_IS_PLAYING),
            ("NSDLoad", FN_NS_D_LOAD),
            ("NSDCall", FN_NS_D_CALL),
            ("NSDDLL", FN_NS_D_DLL),
            ("NSDSp", FN_NS_D_SP),
            ("NSDSp2", FN_NS_D_SP2),
            ("NSDPresent", FN_NS_D_PRESENT),
            ("NSDPresentRect", FN_NS_D_PRESENT_RECT),
            ("NSDSetSprite", FN_NS_D_SET_SPRITE),
            ("NSDDelete", FN_NS_D_DELETE),
            ("NSInvalidate", FN_NS_INVALIDATE),
            ("NSGetFileInfo", FN_NS_GET_FILE_INFO),
            ("NSGetWindowSize", FN_NS_GET_WINDOW_SIZE),
            ("NSVersion", FN_NS_VERSION),
            ("NL_dofile", FN_NL_DOFILE),
            ("NL_bind", FN_NL_BIND),
        ];
        for (name, id) in globals {
            let f = vm.host_function(id);
            vm.set_global(name, f)?;
        }

        // Sandboxed `io` table + file handle metatable.
        let file_methods = vm.new_table();
        for (name, id) in [
            ("read", FN_FILE_READ),
            ("seek", FN_FILE_SEEK),
            ("write", FN_FILE_WRITE),
            ("flush", FN_FILE_FLUSH),
            ("setvbuf", FN_FILE_SETVBUF),
            ("close", FN_FILE_CLOSE),
        ] {
            let f = vm.host_function(id);
            vm.set_field(file_methods, name, f)?;
        }
        let file_meta = vm.new_table();
        vm.set_field(file_meta, "__index", LVal::Table(file_methods))?;
        vm.registry.push(LVal::Table(file_meta));

        let io_tbl = vm.new_table();
        let io_open = vm.host_function(FN_IO_OPEN);
        let io_type = vm.host_function(FN_IO_TYPE);
        vm.set_field(io_tbl, "open", io_open)?;
        vm.set_field(io_tbl, "type", io_type)?;
        vm.set_global("io", LVal::Table(io_tbl))?;

        // Extend `os` with sandboxed `remove` and `rename`.
        if let LVal::Table(os_tbl) = vm.global("os") {
            let rm = vm.host_function(FN_OS_REMOVE);
            let rn = vm.host_function(FN_OS_RENAME);
            vm.set_field(os_tbl, "remove", rm)?;
            vm.set_field(os_tbl, "rename", rn)?;
        }

        // Register built-in NScripter native Lua extension modules in `package.preload`.
        if let LVal::Table(pkg) = vm.global("package") {
            if let Ok(LVal::Table(preload)) = vm.get_field(pkg, "preload") {
                let nsutf_loader = vm.host_function(FN_LOAD_NSUTF);
                let dpshadow_loader = vm.host_function(FN_LOAD_DPSHADOW);
                vm.set_field(preload, "nsutf", nsutf_loader)?;
                vm.set_field(preload, "dpshadow", dpshadow_loader)?;
            }
        }

        Ok(Self {
            vm,
            stack: Vec::new(),
            loaded: false,
            ogg: BTreeMap::new(),
            nsd: BTreeMap::new(),
            nsd_layers: BTreeSet::new(),
            files: BTreeMap::new(),
            next_file_id: FILE_META_USERDATA_BASE,
            file_meta,
            last_okbox: None,
            latched_click: (false, false, 0),
            buttons_down: 0,
            end_called: false,
        })
    }

    fn sync_roots(&mut self) {
        self.vm.registry.clear();
        self.vm.registry.push(LVal::Table(self.file_meta));
        for frame in &self.stack {
            self.vm.registry.push(LVal::Thread(frame.thread_id));
        }
    }

    fn push_frame(&mut self, func: LVal, args: Tokens, resume_values: Vec<LVal>, kind: LuaFrameKind) -> Result<()> {
        let LVal::Thread(thread_id) = self.vm.create_thread(func) else {
            unreachable!()
        };
        self.stack.push(LuaFrame {
            thread_id,
            args,
            resume_values,
            pending_exec: VecDeque::new(),
            kind,
        });
        self.sync_roots();
        Ok(())
    }

    fn find_global_ci(&self, prefix: &str, name: &str) -> Result<Option<LVal>> {
        let exact = format!("{prefix}{name}");
        let v = self.vm.global(&exact);
        if !v.is_nil() {
            return Ok(Some(v));
        }
        let lower = format!("{prefix}{}", name.to_ascii_lowercase());
        let v = self.vm.global(&lower);
        if !v.is_nil() {
            return Ok(Some(v));
        }
        let tbl = self.vm.table(self.vm.globals)?;
        for (k, val) in tbl.values() {
            if let Some(bytes) = k.as_bytes() {
                if let Ok(s) = std::str::from_utf8(bytes) {
                    if s.eq_ignore_ascii_case(&exact) && !val.is_nil() {
                        return Ok(Some(val.clone()));
                    }
                }
            }
        }
        Ok(None)
    }
}

struct LuaState<'a> {
    stack: &'a mut Vec<LuaFrame>,
    ogg: &'a mut BTreeMap<u32, OggSlot>,
    nsd: &'a mut BTreeMap<i32, NsdSlot>,
    nsd_layers: &'a mut BTreeSet<u32>,
    files: &'a mut BTreeMap<u32, OpenFile>,
    next_file_id: &'a mut u32,
    file_meta: TableRef,
    last_okbox: &'a mut Option<(String, String)>,
    latched_click: &'a mut (bool, bool, i32),
    buttons_down: u64,
    pushed_child: Option<(LVal, Tokens, Vec<LVal>, LuaFrameKind)>,
}

struct Bridge<'a, 'h> {
    vm: &'a mut NscripterVm,
    host: &'a mut (dyn HostServices + 'h),
    rt: LuaState<'a>,
}

impl<'a, 'h> Bridge<'a, 'h> {
    fn decode(&self, bytes: &[u8]) -> String {
        self.vm.decode_lua_bytes(bytes)
    }

    fn encode(&self, text: &str) -> Vec<u8> {
        self.vm.encode_lua_str(text)
    }

    fn arg_int(args: &[LVal], index: usize, name: &str) -> Result<i32> {
        let v = args.get(index).with_context(|| format!("{name}: missing argument #{}", index + 1))?;
        let n = v.as_f64().with_context(|| format!("{name}: argument #{} must be a number", index + 1))?;
        Ok(n.trunc() as i32)
    }

    fn arg_f64(args: &[LVal], index: usize, name: &str) -> Result<f64> {
        let v = args.get(index).with_context(|| format!("{name}: missing argument #{}", index + 1))?;
        v.as_f64().with_context(|| format!("{name}: argument #{} must be a number", index + 1))
    }

    fn arg_str(&self, args: &[LVal], index: usize, name: &str) -> Result<String> {
        let v = args.get(index).with_context(|| format!("{name}: missing argument #{}", index + 1))?;
        let bytes = v.as_bytes().with_context(|| format!("{name}: argument #{} must be a string", index + 1))?;
        Ok(self.decode(bytes))
    }

    fn arg_bytes<'b>(args: &'b [LVal], index: usize, name: &str) -> Result<&'b [u8]> {
        let v = args.get(index).with_context(|| format!("{name}: missing argument #{}", index + 1))?;
        v.as_bytes().with_context(|| format!("{name}: argument #{} must be a string", index + 1))
    }

    fn active_args(&mut self) -> Result<&mut Tokens> {
        self.rt
            .stack
            .last_mut()
            .map(|f| &mut f.args)
            .context("NSPop* called outside a Lua command")
    }

    fn exec_script_string(&mut self, lua: &mut Lua, raw: &str) -> Result<()> {
        let mut stmts = split_nsexec_statements(raw);
        while let Some(stmt) = stmts.pop_front() {
            let trimmed = stmt.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(child) = self.vm.execute_from_lua_step(trimmed, self.host, lua)? {
                self.rt.pushed_child = Some(child);
                if let Some(frame) = self.rt.stack.last_mut() {
                    for s in stmts.into_iter().rev() {
                        frame.pending_exec.push_front(s);
                    }
                }
                if lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                return Ok(());
            }
            if !matches!(self.vm.state.wait, Wait::None) {
                if let Some(frame) = self.rt.stack.last_mut() {
                    for s in stmts.into_iter().rev() {
                        frame.pending_exec.push_front(s);
                    }
                }
                if lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                return Ok(());
            }
        }
        Ok(())
    }

    fn remove_nsd_layer(&mut self, slot: i32) {
        if slot < 0 {
            return;
        }
        let id = NSD_LAYER + slot as u32;
        if self.rt.nsd_layers.remove(&id) {
            self.vm.remove_layer(id);
        }
    }
}

impl<'a, 'h> LuaHost for Bridge<'a, 'h> {
    fn call(&mut self, lua: &mut Lua, id: u32, args: Vec<LVal>) -> Result<Vec<LVal>> {
        match id {
            FN_NS_EXEC => {
                let cmd = self.arg_str(&args, 0, "NSExec")?;
                self.exec_script_string(lua, &cmd)?;
                Ok(vec![])
            }
            FN_NS_GOTO => {
                let label = self.arg_str(&args, 0, "NSGoto")?;
                let target = self.vm.program.as_ref().context("program missing")?.label(&label)?;
                self.vm.state.native.visited.insert(label.trim_start_matches('*').to_ascii_lowercase());
                self.vm.state.pc = target;
                Ok(vec![])
            }
            FN_NS_GOSUB => {
                let label = self.arg_str(&args, 0, "NSGosub")?;
                ensure!(self.vm.state.calls.len() < 128, "native gosub nesting");
                let target = self.vm.program.as_ref().context("program missing")?.label(&label)?;
                self.vm.state.native.visited.insert(label.trim_start_matches('*').to_ascii_lowercase());
                self.vm.state.calls.push(Call {
                    next: self.vm.state.pc,
                    params: vec![],
                    cursor: 0,
                });
                self.vm.state.pc = target;
                Ok(vec![])
            }
            FN_NS_RETURN => {
                let frame = self.vm.state.calls.pop().context("NSReturn outside gosub")?;
                self.vm.state.pc = frame.next;
                Ok(vec![])
            }
            FN_NS_END => {
                if let Some((title, msg)) = self.rt.last_okbox.take() {
                    if title.to_ascii_lowercase().contains("error") {
                        bail!("NScripter Lua error ({title}): {msg}");
                    }
                }
                self.vm.state.halted = true;
                self.vm.state.wait = Wait::None;
                if lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                Ok(vec![])
            }
            FN_NS_OK_BOX => {
                let message = args.first().map(|v| self.decode(&v.display_in(lua.dialect))).unwrap_or_default();
                let title = args.get(1).map(|v| self.decode(&v.display_in(lua.dialect))).unwrap_or_default();
                log::warn!("nscripter-lua NSOkBox [{title}]: {message}");
                *self.rt.last_okbox = Some((title, message));
                Ok(vec![])
            }
            FN_NS_POP_INT => {
                let vars = self.vm.state.vars.clone();
                let value = self.active_args()?.expr(&vars)?.int()?;
                Ok(vec![LVal::Num(f64::from(value))])
            }
            FN_NS_POP_STR => {
                let vars = self.vm.state.vars.clone();
                let value = self.active_args()?.expr(&vars)?.string()?;
                Ok(vec![LVal::bytes(&self.encode(&value))])
            }
            FN_NS_POP_INT_REF => {
                let vars = self.vm.state.vars.clone();
                let tok = self.active_args()?.variable()?;
                let Token::IntVar(idx) = vars.resolve(tok)? else {
                    bail!("NSPopIntRef requires an integer variable");
                };
                Ok(vec![LVal::Num(f64::from(idx))])
            }
            FN_NS_POP_STR_REF => {
                let vars = self.vm.state.vars.clone();
                let tok = self.active_args()?.variable()?;
                let Token::StrVar(idx) = vars.resolve(tok)? else {
                    bail!("NSPopStrRef requires a string variable");
                };
                Ok(vec![LVal::Num(f64::from(idx))])
            }
            FN_NS_POP_ID => {
                let tokens = self.active_args()?;
                if let Some(Token::Word(w)) = tokens.peek().cloned() {
                    tokens.at += 1;
                    Ok(vec![LVal::bytes(&self.encode(&w.to_ascii_lowercase()))])
                } else {
                    Ok(vec![LVal::str("")])
                }
            }
            FN_NS_POP_COMMA => {
                self.active_args()?.comma()?;
                Ok(vec![])
            }
            FN_NS_CHECK_COMMA => {
                let has = matches!(self.active_args()?.peek(), Some(Token::Comma));
                Ok(vec![LVal::Bool(has)])
            }
            FN_NS_GET_INT_VALUE => {
                let idx = Self::arg_int(&args, 0, "NSGetIntValue")?;
                ensure!((0..10000).contains(&idx), "NSGetIntValue index {idx} out of range");
                let val = self.vm.state.vars.ints.get(&(idx as u16)).copied().unwrap_or(0);
                Ok(vec![LVal::Num(f64::from(val))])
            }
            FN_NS_SET_INT_VALUE => {
                let idx = Self::arg_int(&args, 0, "NSSetIntValue")?;
                let val = Self::arg_int(&args, 1, "NSSetIntValue")?;
                ensure!((0..10000).contains(&idx), "NSSetIntValue index {idx} out of range");
                self.vm.state.vars.set(Token::IntVar(idx as u16), Value::Int(val))?;
                if self.vm.state.native.globals_enabled && idx >= 200 {
                    self.vm.persistent_dirty = true;
                }
                Ok(vec![])
            }
            FN_NS_GET_STR_VALUE => {
                let idx = Self::arg_int(&args, 0, "NSGetStrValue")?;
                ensure!((0..10000).contains(&idx), "NSGetStrValue index {idx} out of range");
                let val = self.vm.state.vars.strings.get(&(idx as u16)).cloned().unwrap_or_default();
                Ok(vec![LVal::bytes(&self.encode(&val))])
            }
            FN_NS_SET_STR_VALUE => {
                let idx = Self::arg_int(&args, 0, "NSSetStrValue")?;
                let val = self.arg_str(&args, 1, "NSSetStrValue")?;
                ensure!((0..10000).contains(&idx), "NSSetStrValue index {idx} out of range");
                self.vm.state.vars.set(Token::StrVar(idx as u16), Value::Str(val))?;
                if self.vm.state.native.globals_enabled && idx >= 200 {
                    self.vm.persistent_dirty = true;
                }
                Ok(vec![])
            }
            FN_NS_TIMER => Ok(vec![LVal::Num(self.host.now_ms() as f64)]),
            FN_NS_UPDATE => {
                self.vm.flush(self.host)?;
                self.vm.state.wait = Wait::NextFrame;
                if lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                Ok(vec![])
            }
            FN_NS_SLEEP => {
                let ms = Self::arg_int(&args, 0, "NSSleep")?.clamp(0, 600_000) as u64;
                if ms > 0 {
                    self.vm.state.wait = Wait::Time(self.host.now_ms().saturating_add(ms));
                    if lua.yieldable() {
                        lua.request_yield(vec![])?;
                    }
                }
                Ok(vec![])
            }
            FN_NS_GET_CLICK => {
                let (l, r, w) = std::mem::replace(self.rt.latched_click, (false, false, 0));
                let ld = self.rt.buttons_down & buttons::MOUSE_LEFT != 0;
                let rd = self.rt.buttons_down & buttons::MOUSE_RIGHT != 0;
                Ok(vec![
                    LVal::Bool(l),
                    LVal::Bool(r),
                    LVal::Num(f64::from(w)),
                    LVal::Bool(ld),
                    LVal::Bool(rd),
                ])
            }
            FN_NS_GET_MOUSE => {
                let [x, y] = self.vm.state.native.pointer;
                Ok(vec![LVal::Num(f64::from(x)), LVal::Num(f64::from(y))])
            }
            FN_NS_GET_KEY => {
                let key = self.arg_str(&args, 0, "NSGetKey")?.to_ascii_uppercase();
                let bit = lua_key_button(&key);
                let down = bit != 0 && (self.rt.buttons_down & bit != 0);
                Ok(vec![LVal::Bool(down)])
            }
            FN_NS_GET_SKIP => {
                let mode = if self.vm.state.native.skip_mode {
                    1
                } else if self.vm.state.native.automode {
                    2
                } else {
                    0
                };
                Ok(vec![LVal::Num(f64::from(mode))])
            }
            FN_NS_LUA_ANIM_MODE => {
                let enable = args.first().is_some_and(LVal::truthy);
                self.vm.state.native.lua_anim_mode = enable;
                Ok(vec![])
            }
            FN_NS_LUA_ANIM_INTERVAL => {
                let ms = Self::arg_int(&args, 0, "NSLuaAnimationInterval")?.max(1) as u64;
                self.vm.state.native.lua_anim_interval_ms = ms;
                Ok(vec![])
            }
            FN_NS_EXEC_ANIMATION => {
                if self.vm.state.native.lua_anim_mode
                    && self.vm.state.native.luacalls.contains("animation")
                {
                    let func = lua.global("NSCALL_animation");
                    if !func.is_nil() {
                        self.rt.pushed_child = Some((
                            func,
                            Tokens { values: vec![], at: 0 },
                            vec![],
                            LuaFrameKind::CallAnimation,
                        ));
                        if lua.yieldable() {
                            lua.request_yield(vec![])?;
                        }
                    }
                }
                Ok(vec![])
            }
            FN_NS_SP_LOAD => {
                let no = Self::arg_int(&args, 0, "NSSpLoad")?;
                let spec = self.arg_str(&args, 1, "NSSpLoad")?;
                ensure!((0..1000).contains(&no), "NSSpLoad sprite {no} out of range");
                let id = SPRITE + no as u32;
                let (x, y, opacity, visible) = self
                    .vm
                    .state
                    .layers
                    .get(&id)
                    .map(|l| {
                        (
                            l["rect"][0].as_i64().unwrap_or(0) as i32,
                            l["rect"][1].as_i64().unwrap_or(0) as i32,
                            l["opacity"].as_i64().unwrap_or(255) as i32,
                            l["visible"].as_bool().unwrap_or(false),
                        )
                    })
                    .unwrap_or((0, 0, 255, false));
                self.vm.start_image(
                    id,
                    &spec,
                    json!({"rect":[x,y,null,null],"order":[1000-no,0],"opacity":opacity,"visible":visible}),
                    false,
                    0,
                    self.host,
                )?;
                if !matches!(self.vm.state.wait, Wait::None) && lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                Ok(vec![])
            }
            FN_NS_SP_MOVE => {
                let no = Self::arg_int(&args, 0, "NSSpMove")?;
                let x = Self::arg_int(&args, 1, "NSSpMove")?;
                let y = Self::arg_int(&args, 2, "NSSpMove")?;
                let alpha = args.get(3).and_then(LVal::as_f64).map(|n| n.trunc() as i32);
                ensure!((0..1000).contains(&no), "NSSpMove sprite {no} out of range");
                let id = SPRITE + no as u32;
                if let Some(layer) = self.vm.state.layers.get_mut(&id) {
                    layer["rect"][0] = json!(x);
                    layer["rect"][1] = json!(y);
                    if let Some(a) = alpha {
                        layer["opacity"] = json!(a.clamp(0, 255));
                    }
                    self.vm.state.dirty.insert(id);
                }
                Ok(vec![])
            }
            FN_NS_SP_VISIBLE => {
                let no = Self::arg_int(&args, 0, "NSSpVisible")?;
                let visible = args.get(1).is_some_and(LVal::truthy);
                ensure!((0..1000).contains(&no), "NSSpVisible sprite {no} out of range");
                let id = SPRITE + no as u32;
                if let Some(layer) = self.vm.state.layers.get_mut(&id) {
                    layer["visible"] = json!(visible);
                    self.vm.state.dirty.insert(id);
                }
                Ok(vec![])
            }
            FN_NS_SP_CLEAR => {
                let no = Self::arg_int(&args, 0, "NSSpClear")?;
                if no < 0 {
                    let ids: Vec<u32> = self
                        .vm
                        .state
                        .layers
                        .keys()
                        .copied()
                        .filter(|id| (SPRITE..SPRITE + 1000).contains(id))
                        .collect();
                    for id in ids {
                        self.vm.remove_layer(id);
                    }
                } else {
                    ensure!(no < 1000, "NSSpClear sprite {no} out of range");
                    self.vm.remove_layer(SPRITE + no as u32);
                }
                Ok(vec![])
            }
            FN_NS_SP_GET_POS => {
                let no = Self::arg_int(&args, 0, "NSSpGetPos")?;
                ensure!((0..1000).contains(&no), "NSSpGetPos sprite {no} out of range");
                let rect = self.vm.sprite_rect(SPRITE + no as u32).unwrap_or([0; 4]);
                Ok(vec![LVal::Num(rect[0] as f64), LVal::Num(rect[1] as f64)])
            }
            FN_NS_SP_GET_INFO => {
                let no = Self::arg_int(&args, 0, "NSSpGetInfo")?;
                ensure!((0..1000).contains(&no), "NSSpGetInfo sprite {no} out of range");
                let id = SPRITE + no as u32;
                let rect = self
                    .vm
                    .sprite_rect(id)
                    .with_context(|| format!("NSSpGetInfo: sprite {no} not loaded"))?;
                let cells = self
                    .vm
                    .state
                    .native
                    .animations
                    .get(&id)
                    .map_or(1, |a| i32::from(a.sequence.cells));
                Ok(vec![
                    LVal::Num(rect[2] as f64),
                    LVal::Num(rect[3] as f64),
                    LVal::Num(f64::from(cells)),
                ])
            }
            FN_NS_SP_CELL => {
                let no = Self::arg_int(&args, 0, "NSSpCell")?;
                let cell = Self::arg_int(&args, 1, "NSSpCell")?;
                ensure!((0..1000).contains(&no), "NSSpCell sprite {no} out of range");
                let id = SPRITE + no as u32;
                let anim = self
                    .vm
                    .state
                    .native
                    .animations
                    .entry(id)
                    .or_insert_with(|| native::SpriteAnimation::still(1));
                anim.fixed_cell = Some(cell.max(0) as u32);
                Ok(vec![])
            }
            FN_NS_SP2_LOAD => {
                let no = Self::arg_int(&args, 0, "NSSp2Load")?;
                let spec = self.arg_str(&args, 1, "NSSp2Load")?;
                ensure!((0..1000).contains(&no), "NSSp2Load sprite {no} out of range");
                let id = SPRITE2 + no as u32;
                self.vm.start_image(
                    id,
                    &spec,
                    json!({
                        "rect":[0,0,null,null],"order":[1000-no,1],"opacity":255,"blend":"normal",
                        "visible":false,
                        "transform":{"scale_x":1.0,"scale_y":1.0,"rotate":0.0},
                    }),
                    false,
                    0,
                    self.host,
                )?;
                if !matches!(self.vm.state.wait, Wait::None) && lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                Ok(vec![])
            }
            FN_NS_SP2_MOVE => {
                let no = Self::arg_int(&args, 0, "NSSp2Move")?;
                let cx = Self::arg_int(&args, 1, "NSSp2Move")?;
                let cy = Self::arg_int(&args, 2, "NSSp2Move")?;
                let sx = Self::arg_f64(&args, 3, "NSSp2Move")?;
                let sy = Self::arg_f64(&args, 4, "NSSp2Move")?;
                let rot = Self::arg_f64(&args, 5, "NSSp2Move")?;
                let alpha = args.get(6).and_then(LVal::as_f64).unwrap_or(255.0);
                let blend_mode = args.get(7).and_then(LVal::as_f64).map(|v| v.trunc() as i32);
                ensure!((0..1000).contains(&no), "NSSp2Move sprite {no} out of range");
                let id = SPRITE2 + no as u32;
                if let Some(layer) = self.vm.state.layers.get_mut(&id) {
                    let w = layer["rect"][2].as_i64().unwrap_or(0);
                    let h = layer["rect"][3].as_i64().unwrap_or(0);
                    layer["rect"][0] = json!(i64::from(cx) - w / 2);
                    layer["rect"][1] = json!(i64::from(cy) - h / 2);
                    layer["transform"]["scale_x"] = json!(sx as f32 / 100.0);
                    layer["transform"]["scale_y"] = json!(sy as f32 / 100.0);
                    layer["transform"]["rotate"] = json!((rot as f32).to_radians());
                    layer["transform"]["pivot_x"] = json!(w as f32 / 2.0);
                    layer["transform"]["pivot_y"] = json!(h as f32 / 2.0);
                    layer["opacity"] = json!((alpha.trunc() as i32).clamp(0, 255));
                    layer["visible"] = json!(true);
                    if let Some(mode) = blend_mode {
                        layer["blend"] = json!(match mode {
                            1 => "add",
                            2 => "subtract",
                            _ => "normal",
                        });
                    }
                    self.vm.state.dirty.insert(id);
                }
                Ok(vec![])
            }
            FN_NS_SP2_VISIBLE => {
                let no = Self::arg_int(&args, 0, "NSSp2Visible")?;
                let visible = args.get(1).is_some_and(LVal::truthy);
                ensure!((0..1000).contains(&no), "NSSp2Visible sprite {no} out of range");
                let id = SPRITE2 + no as u32;
                if let Some(layer) = self.vm.state.layers.get_mut(&id) {
                    layer["visible"] = json!(visible);
                    self.vm.state.dirty.insert(id);
                }
                Ok(vec![])
            }
            FN_NS_SP2_CLEAR => {
                let no = Self::arg_int(&args, 0, "NSSp2Clear")?;
                if no < 0 {
                    let ids: Vec<u32> = self
                        .vm
                        .state
                        .layers
                        .keys()
                        .copied()
                        .filter(|id| (SPRITE2..SPRITE2 + 1000).contains(id))
                        .collect();
                    for id in ids {
                        self.vm.remove_layer(id);
                    }
                } else {
                    ensure!(no < 1000, "NSSp2Clear sprite {no} out of range");
                    self.vm.remove_layer(SPRITE2 + no as u32);
                }
                Ok(vec![])
            }
            FN_NS_OGG_LOAD => {
                let ch = Self::arg_int(&args, 0, "NSOggLoad")?;
                let path = self.arg_str(&args, 1, "NSOggLoad")?;
                ensure!((0..256).contains(&ch), "NSOggLoad channel {ch} out of range");
                let ch = ch as u32;
                let _ = self.host.submit_audio(
                    self.vm.client,
                    AudioRequest::Stop {
                        channel: OGG_CHANNEL_BASE + ch,
                        fade_ms: 0.0,
                    },
                );
                let resolved = self.vm.resolve_asset(&path, self.host)?;
                if resolved.is_none() {
                    log::warn!("nscripter-lua: NSOggLoad '{path}' unavailable on channel {ch}");
                }
                let gain = self.rt.ogg.get(&ch).map_or(1.0, |s| s.gain);
                self.rt.ogg.insert(ch, OggSlot { path: resolved, gain });
                Ok(vec![])
            }
            FN_NS_OGG_VOLUME => {
                let ch = Self::arg_int(&args, 0, "NSOggVolume")?;
                let db = Self::arg_int(&args, 1, "NSOggVolume")?;
                ensure!((0..256).contains(&ch), "NSOggVolume channel {ch} out of range");
                let ch = ch as u32;
                let gain = ds_db_to_gain(db);
                self.rt
                    .ogg
                    .entry(ch)
                    .and_modify(|s| s.gain = gain)
                    .or_insert(OggSlot { path: None, gain });
                let _ = self.host.submit_audio(
                    self.vm.client,
                    AudioRequest::SetGain {
                        channel: OGG_CHANNEL_BASE + ch,
                        gain,
                        fade_ms: 0.0,
                    },
                );
                Ok(vec![])
            }
            FN_NS_OGG_PLAY | FN_NS_OGG_PLAY2 => {
                let ch = Self::arg_int(&args, 0, "NSOggPlay")?;
                ensure!((0..256).contains(&ch), "NSOggPlay channel {ch} out of range");
                let ch = ch as u32;
                let (looping, loop_start) = if id == FN_NS_OGG_PLAY2 {
                    let point = Self::arg_f64(&args, 1, "NSOggPlay2")?.max(0.0) as u64;
                    (true, point)
                } else {
                    (args.get(1).is_some_and(LVal::truthy), 0)
                };
                let Some(slot) = self.rt.ogg.get(&ch).cloned() else {
                    return Ok(vec![]);
                };
                let Some(path) = slot.path else {
                    return Ok(vec![]);
                };
                let bus = if (25..=41).contains(&ch) {
                    PcmBus::Music
                } else {
                    PcmBus::Sfx
                };
                match self.host.begin_audio(
                    self.vm.client,
                    AudioRequest::PlayAsset {
                        channel: OGG_CHANNEL_BASE + ch,
                        source: AudioAsset {
                            path: VfsPath::new(Mount::Asset, &path)?,
                            frame_limit: None,
                        },
                        intro: None,
                        parameters: AudioParameters {
                            gain: slot.gain,
                            looping,
                            loop_start,
                            clamp_range: loop_start > 0,
                            bus,
                            ..Default::default()
                        },
                    },
                ) {
                    Ok(ticket) => {
                        self.vm.state.wait = Wait::Audio {
                            ticket,
                            next: self.vm.state.pc,
                        };
                        if lua.yieldable() {
                            lua.request_yield(vec![])?;
                        }
                    }
                    Err(error) => {
                        log::warn!("nscripter-lua: NSOggPlay '{path}' failed on ch {ch}: {error:#}");
                    }
                }
                Ok(vec![])
            }
            FN_NS_OGG_FADE => {
                let ch = Self::arg_int(&args, 0, "NSOggFade")?;
                let _start_db = Self::arg_int(&args, 1, "NSOggFade")?;
                let end_db = Self::arg_int(&args, 2, "NSOggFade")?;
                let ms = Self::arg_int(&args, 3, "NSOggFade")?.max(0) as f32;
                let stop_after = args.get(4).is_some_and(LVal::truthy);
                ensure!((0..256).contains(&ch), "NSOggFade channel {ch} out of range");
                let ch = ch as u32;
                let gain = ds_db_to_gain(end_db);
                if let Some(slot) = self.rt.ogg.get_mut(&ch) {
                    slot.gain = gain;
                }
                let _ = self.host.submit_audio(
                    self.vm.client,
                    AudioRequest::FadeGain {
                        channel: OGG_CHANNEL_BASE + ch,
                        gain,
                        fade_ms: ms,
                        stop_after,
                    },
                );
                Ok(vec![])
            }
            FN_NS_OGG_CLOSE => {
                let ch = Self::arg_int(&args, 0, "NSOggClose")?;
                ensure!((0..256).contains(&ch), "NSOggClose channel {ch} out of range");
                let ch = ch as u32;
                let _ = self.host.submit_audio(
                    self.vm.client,
                    AudioRequest::Stop {
                        channel: OGG_CHANNEL_BASE + ch,
                        fade_ms: 0.0,
                    },
                );
                self.rt.ogg.remove(&ch);
                Ok(vec![])
            }
            FN_NS_OGG_IS_PLAYING => {
                let ch = Self::arg_int(&args, 0, "NSOggIsPlaying")?;
                ensure!((0..256).contains(&ch), "NSOggIsPlaying channel {ch} out of range");
                let playing = self
                    .host
                    .audio_playing(self.vm.client, OGG_CHANNEL_BASE + ch as u32)
                    .unwrap_or(false);
                Ok(vec![LVal::Bool(playing)])
            }
            FN_NS_D_DLL => {
                let dll = self.arg_str(&args, 0, "NSDDLL")?;
                let proc = self.arg_str(&args, 1, "NSDDLL")?;
                let norm = dll.replace('\\', "/").to_ascii_lowercase();
                let base = norm.rsplit('/').next().unwrap_or(&norm);
                if base == "deffontd.dll" && proc.eq_ignore_ascii_case("Font") {
                    Ok(vec![LVal::Num(DEFFONTD_HANDLE as f64)])
                } else {
                    bail!("unsupported NSDDLL `{dll}` proc `{proc}`");
                }
            }
            FN_NS_D_LOAD => {
                let slot = Self::arg_int(&args, 0, "NSDLoad")?;
                let raw = self.arg_str(&args, 1, "NSDLoad")?;
                let path = raw
                    .strip_prefix(':')
                    .and_then(|s| s.split_once(';').map(|(_, p)| p))
                    .unwrap_or(&raw);
                if let Some(resolved) = self.vm.resolve_asset(path, self.host)? {
                    let size = self.host.image_metadata(self.vm.client)?.size(&resolved)?;
                    self.rt.nsd.insert(slot, NsdSlot::Image { asset: resolved, size });
                } else {
                    log::warn!("nscripter-lua: NSDLoad '{path}' unavailable for slot {slot}");
                }
                Ok(vec![])
            }
            FN_NS_D_CALL => {
                let slot = Self::arg_int(&args, 0, "NSDCall")?;
                let size_spec = self.arg_str(&args, 1, "NSDCall")?;
                let handle = Self::arg_int(&args, 2, "NSDCall")?;
                let param = self.arg_str(&args, 3, "NSDCall")?;
                ensure!(i64::from(handle) == DEFFONTD_HANDLE, "unsupported NSDCall handle {handle}");
                let (w, h) = parse_nsd_size(&size_spec)?;
                let text = build_deffontd_text(w, h, &param, &self.vm.config.text.color)?;
                self.rt.nsd.insert(slot, text);
                Ok(vec![])
            }
            FN_NS_D_SP => {
                let slot = Self::arg_int(&args, 0, "NSDSp")?;
                let x = Self::arg_int(&args, 1, "NSDSp")?;
                let y = Self::arg_int(&args, 2, "NSDSp")?;
                let w = Self::arg_int(&args, 3, "NSDSp")?;
                let h = Self::arg_int(&args, 4, "NSDSp")?;
                let _sx = Self::arg_int(&args, 5, "NSDSp")?;
                let _sy = Self::arg_int(&args, 6, "NSDSp")?;
                let alpha = args.get(7).and_then(LVal::as_f64).unwrap_or(255.0).trunc() as i32;
                if slot >= 0 {
                    if let Some(entry) = self.rt.nsd.get(&slot).cloned() {
                        let lid = NSD_LAYER + slot as u32;
                        let layer = match entry {
                            NsdSlot::Image { asset, .. } => json!({
                                "id": lid, "rect": [x, y, w, h], "order": [28000, slot],
                                "opacity": alpha.clamp(0, 255), "visible": true,
                                "paint": {"kind": "image", "asset": asset}
                            }),
                            NsdSlot::Text { font_size, color, glyphs, .. } => {
                                let total = glyphs.len();
                                json!({
                                    "id": lid, "rect": [x, y, w, h], "order": [28000, slot],
                                    "opacity": alpha.clamp(0, 255), "visible": true,
                                    "paint": {
                                        "kind": "glyph_run", "font": self.vm.config.font,
                                        "size": font_size, "color": color, "glyphs": glyphs,
                                        "reveal": {"interval_ms": 0, "initial_visible": total}
                                    }
                                })
                            }
                        };
                        self.vm.layer(lid, layer);
                        self.rt.nsd_layers.insert(lid);
                    }
                }
                Ok(vec![])
            }
            FN_NS_D_SP2 => {
                let slot = Self::arg_int(&args, 0, "NSDSp2")?;
                let cx = Self::arg_int(&args, 1, "NSDSp2")?;
                let cy = Self::arg_int(&args, 2, "NSDSp2")?;
                let _sx = Self::arg_int(&args, 3, "NSDSp2")?;
                let _sy = Self::arg_int(&args, 4, "NSDSp2")?;
                let w = Self::arg_int(&args, 5, "NSDSp2")?;
                let h = Self::arg_int(&args, 6, "NSDSp2")?;
                let rx = Self::arg_f64(&args, 7, "NSDSp2")?;
                let ry = Self::arg_f64(&args, 8, "NSDSp2")?;
                let rot = Self::arg_f64(&args, 9, "NSDSp2")?;
                let alpha = args.get(10).and_then(LVal::as_f64).unwrap_or(255.0).trunc() as i32;
                if slot >= 0 {
                    if let Some(NsdSlot::Image { asset, size }) = self.rt.nsd.get(&slot).cloned() {
                        let lid = NSD_LAYER + slot as u32;
                        let dw = if w > 0 { w } else { size[0] as i32 };
                        let dh = if h > 0 { h } else { size[1] as i32 };
                        let layer = json!({
                            "id": lid,
                            "rect": [cx - dw / 2, cy - dh / 2, dw, dh],
                            "order": [28000, slot],
                            "opacity": alpha.clamp(0, 255),
                            "visible": true,
                            "transform": {
                                "scale_x": rx as f32,
                                "scale_y": ry as f32,
                                "pivot_x": dw as f32 / 2.0,
                                "pivot_y": dh as f32 / 2.0,
                                "rotate": (rot as f32).to_radians()
                            },
                            "paint": {"kind": "image", "asset": asset}
                        });
                        self.vm.layer(lid, layer);
                        self.rt.nsd_layers.insert(lid);
                    }
                }
                Ok(vec![])
            }
            FN_NS_D_PRESENT | FN_NS_D_PRESENT_RECT => {
                self.vm.flush(self.host)?;
                self.vm.state.wait = Wait::NextFrame;
                if lua.yieldable() {
                    lua.request_yield(vec![])?;
                }
                Ok(vec![])
            }
            FN_NS_D_SET_SPRITE => {
                let sp = Self::arg_int(&args, 0, "NSDSetSprite")?;
                let slot = Self::arg_int(&args, 1, "NSDSetSprite")?;
                let tag = args
                    .get(2)
                    .and_then(LVal::as_bytes)
                    .map(|b| self.decode(b));
                ensure!((0..1000).contains(&sp), "NSDSetSprite sprite {sp} out of range");
                let id = SPRITE + sp as u32;
                if let Some(entry) = self.rt.nsd.get(&slot).cloned() {
                    let cells = tag
                        .as_deref()
                        .and_then(|t| t.split_once('/'))
                        .and_then(|(_, rest)| rest.split(',').next())
                        .and_then(|c| c.parse::<u16>().ok())
                        .unwrap_or(1)
                        .max(1);
                    let layer = match entry {
                        NsdSlot::Image { asset, size } => json!({
                            "id": id,
                            "rect": [0, 0, size[0] / u32::from(cells), size[1]],
                            "order": [1000 - sp, 0],
                            "opacity": 255,
                            "visible": true,
                            "paint": {"kind": "image", "asset": asset}
                        }),
                        NsdSlot::Text { width, height, font_size, color, glyphs } => {
                            let w = width / i32::from(cells);
                            let glyphs: Vec<Json> = if cells > 1 {
                                glyphs
                                    .into_iter()
                                    .filter(|g| g["baseline"][0].as_i64().unwrap_or(0) < i64::from(w))
                                    .collect()
                            } else {
                                glyphs
                            };
                            let total = glyphs.len();
                            json!({
                                "id": id,
                                "rect": [0, 0, w, height],
                                "order": [1000 - sp, 0],
                                "opacity": 255,
                                "visible": true,
                                "paint": {
                                    "kind": "glyph_run", "font": self.vm.config.font,
                                    "size": font_size, "color": color, "glyphs": glyphs,
                                    "reveal": {"interval_ms": 0, "initial_visible": total}
                                }
                            })
                        }
                    };
                    self.vm.layer(id, layer);
                    if cells > 1 {
                        self.vm
                            .state
                            .native
                            .animations
                            .insert(id, native::SpriteAnimation::still(cells));
                    } else {
                        self.vm.state.native.animations.remove(&id);
                    }
                }
                Ok(vec![])
            }
            FN_NS_D_DELETE => {
                let slot = Self::arg_int(&args, 0, "NSDDelete")?;
                self.rt.nsd.remove(&slot);
                self.remove_nsd_layer(slot);
                Ok(vec![])
            }
            FN_NS_INVALIDATE => {
                let lids: Vec<u32> = std::mem::take(self.rt.nsd_layers).into_iter().collect();
                for lid in lids {
                    self.vm.remove_layer(lid);
                }
                Ok(vec![])
            }
            FN_NS_GET_FILE_INFO => {
                let path = self.arg_str(&args, 0, "NSGetFileInfo")?;
                let Some(resolved) = self.vm.resolve_asset(&path, self.host)? else {
                    return Ok(vec![LVal::Nil]);
                };
                let reader = self
                    .host
                    .storage(self.vm.client)?
                    .open_asset(&VfsPath::new(Mount::Asset, &resolved)?)?;
                let len = reader.len()?;
                Ok(vec![
                    LVal::bytes(&self.encode(&resolved)),
                    LVal::Num(0.0),
                    LVal::Num(len as f64),
                ])
            }
            FN_NS_GET_WINDOW_SIZE => Ok(vec![
                LVal::Num(f64::from(self.vm.config.canvas[0])),
                LVal::Num(f64::from(self.vm.config.canvas[1])),
            ]),
            FN_NS_VERSION => Ok(vec![LVal::Num(296.0)]),
            FN_NL_DOFILE => {
                let path = self.arg_str(&args, 0, "NL_dofile")?;
                let resolved = self
                    .vm
                    .resolve_asset(&path, self.host)?
                    .with_context(|| format!("NL_dofile: `{path}` not found"))?;
                let reader = self
                    .host
                    .storage(self.vm.client)?
                    .open_asset(&VfsPath::new(Mount::Asset, &resolved)?)?;
                let bytes = crysirror_resource::read_all(reader.as_ref(), 16 << 20)?;
                let chunk = lua.compile(&bytes, &format!("@{path}"))?;
                lua.call(&chunk, vec![], self)
            }
            FN_NL_BIND => {
                let dll = self.arg_str(&args, 0, "NL_bind")?;
                let proc = self.arg_str(&args, 1, "NL_bind")?;
                let lua_name = self.arg_str(&args, 2, "NL_bind")?;
                let norm = dll.replace('\\', "/").to_ascii_lowercase();
                let base = norm.rsplit('/').next().unwrap_or(&norm);
                let fid = match (base, proc.as_str()) {
                    ("nsutf.dll", "nsutf_from_ansi") => FN_NSUTF_FROM_ANSI,
                    ("nsutf.dll", "nsutf_to_ansi") => FN_NSUTF_TO_ANSI,
                    ("nsutf.dll", "nsutf_unescape") => FN_NSUTF_UNESCAPE,
                    ("nsutf.dll", "nsutf_escape") => FN_NSUTF_ESCAPE,
                    ("nsutf.dll", "nsutf_version") => FN_NSUTF_VERSION,
                    _ => bail!("unsupported NL_bind `{dll}` function `{proc}`"),
                };
                let f = lua.host_function(fid);
                lua.set_global(&lua_name, f)?;
                Ok(vec![])
            }
            FN_LOAD_NSUTF => {
                for (name, fid) in [
                    ("nsutf_from_ansi", FN_NSUTF_FROM_ANSI),
                    ("nsutf_to_ansi", FN_NSUTF_TO_ANSI),
                    ("nsutf_unescape", FN_NSUTF_UNESCAPE),
                    ("nsutf_escape", FN_NSUTF_ESCAPE),
                    ("nsutf_version", FN_NSUTF_VERSION),
                ] {
                    let f = lua.host_function(fid);
                    lua.set_global(name, f)?;
                }
                Ok(vec![LVal::Bool(true)])
            }
            FN_LOAD_DPSHADOW => {
                for (name, fid) in [
                    ("dpshadow_make", FN_DPSHADOW_MAKE),
                    ("dpshadow_convert", FN_DPSHADOW_CONVERT),
                    ("dpshadow_merge", FN_DPSHADOW_MERGE),
                ] {
                    let f = lua.host_function(fid);
                    lua.set_global(name, f)?;
                }
                Ok(vec![LVal::Bool(true)])
            }
            FN_NSUTF_FROM_ANSI => {
                let bytes = Self::arg_bytes(&args, 0, "nsutf_from_ansi")?;
                let (utf8, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
                Ok(vec![LVal::str(&utf8)])
            }
            FN_NSUTF_TO_ANSI => {
                let bytes = Self::arg_bytes(&args, 0, "nsutf_to_ansi")?;
                let utf8 = String::from_utf8_lossy(bytes);
                let (sjis, _, _) = encoding_rs::SHIFT_JIS.encode(&utf8);
                Ok(vec![LVal::bytes(&sjis)])
            }
            FN_NSUTF_UNESCAPE => {
                let bytes = Self::arg_bytes(&args, 0, "nsutf_unescape")?;
                let src = String::from_utf8_lossy(bytes);
                Ok(vec![LVal::str(&unescape_unicode(&src))])
            }
            FN_NSUTF_ESCAPE => {
                let bytes = Self::arg_bytes(&args, 0, "nsutf_escape")?;
                let except_ascii = args.get(1).is_some_and(LVal::truthy);
                let src = String::from_utf8_lossy(bytes);
                Ok(vec![LVal::str(&escape_unicode(&src, except_ascii))])
            }
            FN_NSUTF_VERSION => Ok(vec![LVal::str("0.1.0")]),
            FN_DPSHADOW_MAKE | FN_DPSHADOW_CONVERT => Ok(vec![]),
            FN_DPSHADOW_MERGE => {
                let dst = Self::arg_int(&args, 0, "dpshadow_merge")?;
                let top = Self::arg_int(&args, 1, "dpshadow_merge")?;
                if (0..1000).contains(&dst) && (0..1000).contains(&top) && dst != top {
                    if let Some(mut layer) = self.vm.state.layers.get(&(SPRITE + top as u32)).cloned() {
                        let lid = SPRITE + dst as u32;
                        layer["id"] = json!(lid);
                        layer["order"] = json!([1000 - dst, 0]);
                        self.vm.layer(lid, layer);
                    }
                }
                Ok(vec![])
            }
            FN_IO_OPEN => {
                let path = self.arg_str(&args, 0, "io.open")?;
                let mode = args
                    .get(1)
                    .and_then(LVal::as_bytes)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_else(|| "r".into());
                let file = if mode.starts_with('r') {
                    let bytes = if let Some(resolved) = self.vm.resolve_asset(&path, self.host)? {
                        let reader = self
                            .host
                            .storage(self.vm.client)?
                            .open_asset(&VfsPath::new(Mount::Asset, &resolved)?)?;
                        Some(crysirror_resource::read_all(
                            reader.as_ref(),
                            crysirror_core::limits::LARGE_ASSET_BYTES,
                        )?)
                    } else {
                        let norm = path.replace('\\', "/");
                        let storage = self.host.storage(self.vm.client)?;
                        if storage.metadata(Mount::Asset, &norm)?.is_some() {
                            let reader = storage.open_asset(&VfsPath::new(Mount::Asset, &norm)?)?;
                            Some(crysirror_resource::read_all(
                                reader.as_ref(),
                                crysirror_core::limits::LARGE_ASSET_BYTES,
                            )?)
                        } else {
                            None
                        }
                    };
                    let Some(data) = bytes else {
                        return Ok(vec![LVal::Nil, LVal::str("file not found")]);
                    };
                    OpenFile {
                        data: Some(data),
                        pos: 0,
                        closed: false,
                    }
                } else {
                    // Write/append handles (e.g., debug logs like tatie_load.log) stay in memory.
                    OpenFile {
                        data: None,
                        pos: 0,
                        closed: false,
                    }
                };
                let fid = *self.rt.next_file_id;
                *self.rt.next_file_id = fid.wrapping_add(1).max(1);
                self.rt.files.insert(fid, file);
                lua.set_userdata_meta(fid, Some(self.rt.file_meta));
                Ok(vec![LVal::UserData(fid)])
            }
            FN_IO_TYPE => {
                let kind = match args.first() {
                    Some(LVal::UserData(fid)) => match self.rt.files.get(fid) {
                        Some(f) if !f.closed => LVal::str("file"),
                        Some(_) => LVal::str("closed file"),
                        None => LVal::Nil,
                    },
                    _ => LVal::Nil,
                };
                Ok(vec![kind])
            }
            FN_FILE_READ => {
                let Some(LVal::UserData(fid)) = args.first() else {
                    bail!("file:read requires file handle");
                };
                let file = self.rt.files.get_mut(fid).context("invalid file handle")?;
                ensure!(!file.closed, "attempt to use a closed file");
                let Some(data) = file.data.as_ref() else {
                    return Ok(vec![LVal::Nil]);
                };
                if file.pos >= data.len() {
                    return Ok(vec![LVal::Nil]);
                }
                let fmt = args.get(1);
                let out = match fmt {
                    Some(v) if v.as_f64().is_some() => {
                        let n = v.as_f64().unwrap().max(0.0) as usize;
                        let end = (file.pos + n).min(data.len());
                        let slice = data[file.pos..end].to_vec();
                        file.pos = end;
                        LVal::bytes(&slice)
                    }
                    Some(v) if v.as_bytes() == Some(b"*a") || v.as_bytes() == Some(b"a") => {
                        let slice = data[file.pos..].to_vec();
                        file.pos = data.len();
                        LVal::bytes(&slice)
                    }
                    _ => {
                        let rest = &data[file.pos..];
                        let nl = rest.iter().position(|&b| b == b'\n');
                        let (line, adv) = match nl {
                            Some(i) => (rest[..i].strip_suffix(b"\r").unwrap_or(&rest[..i]), i + 1),
                            None => (rest, rest.len()),
                        };
                        file.pos += adv;
                        LVal::bytes(line)
                    }
                };
                Ok(vec![out])
            }
            FN_FILE_SEEK => {
                let Some(LVal::UserData(fid)) = args.first() else {
                    bail!("file:seek requires file handle");
                };
                let file = self.rt.files.get_mut(fid).context("invalid file handle")?;
                ensure!(!file.closed, "attempt to use a closed file");
                let whence = args
                    .get(1)
                    .and_then(LVal::as_bytes)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_else(|| "cur".into());
                let offset = args.get(2).and_then(LVal::as_f64).unwrap_or(0.0).trunc() as i64;
                let len = file.data.as_ref().map_or(0, Vec::len) as i64;
                let base = match whence.as_str() {
                    "set" => 0,
                    "end" => len,
                    _ => file.pos as i64,
                };
                let next = (base + offset).clamp(0, len) as usize;
                file.pos = next;
                Ok(vec![LVal::Num(next as f64)])
            }
            FN_FILE_WRITE | FN_FILE_FLUSH | FN_FILE_SETVBUF => Ok(vec![LVal::Bool(true)]),
            FN_FILE_CLOSE => {
                if let Some(LVal::UserData(fid)) = args.first() {
                    if let Some(file) = self.rt.files.get_mut(fid) {
                        file.closed = true;
                        file.data = None;
                    }
                }
                Ok(vec![LVal::Bool(true)])
            }
            FN_OS_REMOVE => {
                let path = self.arg_str(&args, 0, "os.remove")?;
                if let Ok(vfs) = save_vfs_path(&path) {
                    let storage = self.host.storage(self.vm.client)?;
                    if storage.metadata(Mount::Save, vfs.relative())?.is_some() {
                        let _ = storage.remove(&vfs);
                        return Ok(vec![LVal::Bool(true)]);
                    }
                }
                Ok(vec![LVal::Nil, LVal::str("not found")])
            }
            FN_OS_RENAME => {
                let from = self.arg_str(&args, 0, "os.rename")?;
                let to = self.arg_str(&args, 1, "os.rename")?;
                if let (Ok(src), Ok(dst)) = (save_vfs_path(&from), save_vfs_path(&to)) {
                    let storage = self.host.storage(self.vm.client)?;
                    if storage.metadata(Mount::Save, src.relative())?.is_some() {
                        let bytes = storage.read(&src)?;
                        storage.write_atomic(&dst, &bytes)?;
                        let _ = storage.remove(&src);
                        return Ok(vec![LVal::Bool(true)]);
                    }
                }
                Ok(vec![LVal::Nil, LVal::str("rename failed")])
            }
            other => bail!("unknown NScripter Lua host function id {other}"),
        }
    }

    fn require(&mut self, lua: &mut Lua, name: &str) -> Result<Option<LVal>> {
        let rel = name.replace('.', "/");
        for candidate in [
            format!("{rel}.lua"),
            format!("module/{rel}.lua"),
            format!("lib/{rel}.lua"),
        ] {
            if let Some(resolved) = self.vm.resolve_asset(&candidate, self.host)? {
                let reader = self
                    .host
                    .storage(self.vm.client)?
                    .open_asset(&VfsPath::new(Mount::Asset, &resolved)?)?;
                let bytes = crysirror_resource::read_all(reader.as_ref(), 16 << 20)?;
                return Ok(Some(lua.compile(&bytes, &format!("@{candidate}"))?));
            }
        }
        Ok(None)
    }
}

fn ds_db_to_gain(db: i32) -> f32 {
    if db <= -10000 {
        0.0
    } else {
        10f32.powf((db.min(0) as f32) / 1000.0).clamp(0.0, 1.0)
    }
}

fn lua_key_button(key: &str) -> u64 {
    use buttons::*;
    match key {
        "CTRL" | "CONTROL" | "LCONTROL" | "RCONTROL" => CTRL,
        "SHIFT" | "LSHIFT" | "RSHIFT" => SHIFT,
        "ALT" | "MENU" => ALT,
        "SPACE" => SPACE,
        "RETURN" | "ENTER" => ENTER,
        "ESC" | "ESCAPE" => ESCAPE,
        "TAB" => TAB,
        "BACK" | "BACKSPACE" => BACKSPACE,
        "UP" => UP,
        "DOWN" => DOWN,
        "LEFT" => LEFT,
        "RIGHT" => RIGHT,
        "PAGEUP" | "PRIOR" => PAGE_UP,
        "PAGEDOWN" | "NEXT" => PAGE_DOWN,
        "HOME" => HOME,
        "END" => END,
        "INSERT" => INSERT,
        "DELETE" => DELETE,
        "LBUTTON" => MOUSE_LEFT,
        "RBUTTON" => MOUSE_RIGHT,
        "MBUTTON" => MOUSE_MIDDLE,
        "A" => KEY_A,
        "B" => KEY_B,
        "C" => KEY_C,
        "D" => KEY_D,
        "E" => KEY_E,
        "F" => KEY_F,
        "H" => KEY_H,
        "I" => KEY_I,
        "J" => KEY_J,
        "L" => KEY_L,
        "M" => KEY_M,
        "N" => KEY_N,
        "Q" => KEY_Q,
        "R" => KEY_R,
        "S" => KEY_S,
        "T" => KEY_T,
        "V" => KEY_V,
        "W" => KEY_W,
        "Z" => KEY_Z,
        s if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() => {
            KEY_0 << (s.as_bytes()[0] - b'0')
        }
        s if s.starts_with('F') => s[1..]
            .parse::<u32>()
            .ok()
            .filter(|n| (1..=12).contains(n))
            .map_or(0, |n| F1 << (n - 1)),
        _ => 0,
    }
}

fn save_vfs_path(name: &str) -> Result<VfsPath> {
    let norm = asset(name)?;
    let file = norm
        .strip_prefix("savedata/")
        .context("save path must reside under savedata/")?;
    if let Some(slot) = file.strip_prefix("save").and_then(|s| s.strip_suffix(".dat")) {
        let n: i32 = slot.parse()?;
        ensure!((1..=commands::SAVE_SLOTS).contains(&n), "invalid save slot");
        return Ok(VfsPath::new(Mount::Save, &format!("save{n}.json"))?);
    }
    Ok(VfsPath::new(Mount::Save, &norm)?)
}

fn split_nsexec_statements(raw: &str) -> VecDeque<String> {
    let mut out = VecDeque::new();
    let mut quote = None;
    let mut start = 0;
    for (at, ch) in raw.char_indices() {
        if ch == '"' || ch == '`' {
            if quote == Some(ch) {
                quote = None;
            } else if quote.is_none() {
                quote = Some(ch);
            }
        }
        if quote.is_none() && (ch == ':' || ch == ';') {
            let body = raw[start..at].trim();
            if !body.is_empty() {
                out.push_back(body.to_owned());
            }
            start = at + 1;
            if ch == ';' {
                start = raw.len();
                break;
            }
        }
    }
    if start < raw.len() {
        let body = raw[start..].trim();
        if !body.is_empty() {
            out.push_back(body.to_owned());
        }
    }
    out
}

fn parse_nsd_size(spec: &str) -> Result<(i32, i32)> {
    let s = spec.strip_prefix('*').unwrap_or(spec);
    let (w, h) = s.split_once(',').context("NSDCall size format")?;
    Ok((w.trim().parse()?, h.trim().parse()?))
}

fn build_deffontd_text(width: i32, height: i32, param: &str, default_color: &[u8; 4]) -> Result<NsdSlot> {
    // Format: "half_w,h,font,flags[,ruby_w,ruby_h],text"
    let mut parts = param.splitn(5, ',');
    let half_w: i32 = parts.next().unwrap_or("12").trim().parse().unwrap_or(12).max(1);
    let size_h: i32 = parts.next().unwrap_or("24").trim().parse().unwrap_or(24).max(1);
    let _font = parts.next().unwrap_or("");
    let flags = parts.next().unwrap_or("").to_ascii_lowercase();
    let mut rest = parts.next().unwrap_or("");
    let has_ruby = flags.contains('r');
    let bold = flags.contains('b');
    let mut ruby_h = 0i32;
    if has_ruby {
        let mut rp = rest.splitn(3, ',');
        let _rw = rp.next().unwrap_or("0");
        ruby_h = rp.next().unwrap_or("0").trim().parse().unwrap_or(0).max(0);
        rest = rp.next().unwrap_or("");
    }
    let mut glyphs = Vec::new();
    let mut color = *default_color;
    let mut x = 0i32;
    let mut y = ruby_h;
    let line_step = size_h + ruby_h;
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            x = 0;
            y += line_step;
            i += 1;
            continue;
        }
        if c == '%' && i + 1 < chars.len() {
            match chars[i + 1] {
                '#' if i + 8 <= chars.len() => {
                    let hex_str: String = chars[i + 1..i + 8].iter().collect();
                    if let Ok(parsed) = native::color(&hex_str) {
                        color = parsed;
                        i += 8;
                        continue;
                    }
                }
                '(' | ')' => {
                    let ch = chars[i + 1];
                    glyphs.push(json!({"character":ch.to_string(),"baseline":[x,y+size_h],"color":color,"bold":bold}));
                    x += half_w;
                    i += 2;
                    continue;
                }
                'P' => {
                    i += 2;
                    while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                        i += 1;
                    }
                    x += half_w * 2;
                    continue;
                }
                _ => {}
            }
        }
        if has_ruby && c == '(' {
            if let Some(rel_close) = chars[i + 1..].iter().position(|&ch| ch == ')') {
                let inner: String = chars[i + 1..i + 1 + rel_close].iter().collect();
                if let Some((base, reading)) = inner.split_once('/') {
                    let start_x = x;
                    for bc in base.chars() {
                        let adv = if bc.is_ascii() { half_w } else { half_w * 2 };
                        glyphs.push(json!({"character":bc.to_string(),"baseline":[x,y+size_h],"color":color,"bold":bold}));
                        x += adv;
                    }
                    let span = (x - start_x).max(half_w);
                    let rcount = reading.chars().count().max(1) as i32;
                    let step = (span / rcount).max(1);
                    let rsize = ruby_h.max(size_h / 2);
                    for (at, rc) in reading.chars().enumerate() {
                        glyphs.push(json!({"character":rc.to_string(),"baseline":[start_x+at as i32*step,y],"size":rsize,"color":color,"bold":false}));
                    }
                    i += rel_close + 2;
                    continue;
                }
            }
        }
        let adv = if c.is_ascii() { half_w } else { half_w * 2 };
        glyphs.push(json!({"character":c.to_string(),"baseline":[x,y+size_h],"color":color,"bold":bold}));
        x += adv;
        i += 1;
    }
    Ok(NsdSlot::Text {
        width: width.max(1),
        height: height.max(1),
        font_size: size_h.clamp(1, 512) as u16,
        color,
        glyphs,
    })
}

fn escape_unicode(src: &str, except_ascii: bool) -> String {
    let mut out = String::with_capacity(src.len() * 2);
    for ch in src.chars() {
        if except_ascii && ch.is_ascii() {
            out.push(ch);
        } else {
            let mut buf = [0u16; 2];
            for unit in ch.encode_utf16(&mut buf) {
                out.push_str(&format!("\\u{unit:04X}"));
            }
        }
    }
    out
}

fn unescape_unicode(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 6 <= bytes.len() && matches!(bytes[i + 1], b'u' | b'U') {
            if let Ok(code) = u16::from_str_radix(&src[i + 2..i + 6], 16) {
                if (0xD800..=0xDBFF).contains(&code)
                    && i + 12 <= bytes.len()
                    && bytes[i + 6] == b'\\'
                    && matches!(bytes[i + 7], b'u' | b'U')
                {
                    if let Ok(low) = u16::from_str_radix(&src[i + 8..i + 12], 16) {
                        if let Some(ch) = char::decode_utf16([code, low]).next().and_then(Result::ok) {
                            out.push(ch);
                            i += 12;
                            continue;
                        }
                    }
                }
                if let Some(ch) = char::from_u32(u32::from(code)) {
                    out.push(ch);
                    i += 6;
                    continue;
                }
            }
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

impl NscripterVm {
    pub(super) fn decode_lua_bytes(&self, bytes: &[u8]) -> String {
        if self.config.encoding == "sjis" {
            encoding_rs::SHIFT_JIS.decode(bytes).0.into_owned()
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        }
    }

    pub(super) fn encode_lua_str(&self, text: &str) -> Vec<u8> {
        if self.config.encoding == "sjis" {
            encoding_rs::SHIFT_JIS.encode(text).0.into_owned()
        } else {
            text.as_bytes().to_vec()
        }
    }

    pub(super) fn has_active_lua(&self) -> bool {
        self.lua.as_ref().is_some_and(|l| !l.stack.is_empty())
    }

    pub(super) fn record_lua_input(&mut self, input: &InputFrame) {
        if let Some(lua) = self.lua.as_mut() {
            lua.buttons_down = input.buttons_down;
            if input.buttons_pressed & buttons::MOUSE_LEFT != 0 {
                lua.latched_click.0 = true;
            }
            if input.buttons_pressed & buttons::MOUSE_RIGHT != 0 {
                lua.latched_click.1 = true;
            }
            if input.buttons_pressed & buttons::WHEEL_UP != 0 {
                lua.latched_click.2 = 1;
            } else if input.buttons_pressed & buttons::WHEEL_DOWN != 0 {
                lua.latched_click.2 = -1;
            }
        }
    }

    /// Load `system.lua` once (when present in loose files or mounted archives).
    pub(super) fn ensure_lua_loaded(&mut self, host: &mut dyn HostServices) -> Result<()> {
        if self.lua.as_ref().is_some_and(|l| l.loaded) {
            return Ok(());
        }
        let Some(resolved) = self.resolve_asset("system.lua", host)? else {
            return Ok(());
        };
        let reader = host
            .storage(self.client)?
            .open_asset(&VfsPath::new(Mount::Asset, &resolved)?)?;
        let bytes = crysirror_resource::read_all(reader.as_ref(), 16 << 20)?;
        let mut rt = LuaRuntime::new(self.config.encoding == "sjis")?;
        let chunk = rt.vm.compile(&bytes, "@system.lua")?;
        rt.loaded = true;
        rt.push_frame(chunk, Tokens { values: vec![], at: 0 }, vec![], LuaFrameKind::Init)?;
        self.lua = Some(rt);
        Ok(())
    }

    pub(super) fn start_lua_sub(&mut self, name: &str, args: Tokens, host: &mut dyn HostServices) -> Result<()> {
        self.ensure_lua_loaded(host)?;
        let rt = self
            .lua
            .as_mut()
            .with_context(|| format!("luasub `{name}` invoked without system.lua"))?;
        let func = rt
            .find_global_ci("NSCOM_", name)?
            .with_context(|| format!("Lua function `NSCOM_{name}` is not defined"))?;
        rt.push_frame(func, args, vec![], LuaFrameKind::Sub)
    }

    pub(super) fn start_lua_call(
        &mut self,
        event: &str,
        args: Vec<LVal>,
        kind: LuaFrameKind,
        host: &mut dyn HostServices,
    ) -> Result<bool> {
        if !self.state.native.luacalls.contains(event) {
            return Ok(false);
        }
        self.ensure_lua_loaded(host)?;
        let Some(rt) = self.lua.as_mut() else {
            return Ok(false);
        };
        let Some(func) = rt.find_global_ci("NSCALL_", event)? else {
            return Ok(false);
        };
        rt.push_frame(func, Tokens { values: vec![], at: 0 }, args, kind)?;
        Ok(true)
    }

    pub(super) fn trigger_lua_animation(&mut self, host: &mut dyn HostServices) -> Result<()> {
        if !self.state.native.lua_anim_mode
            || !self.state.native.luacalls.contains("animation")
            || self.has_active_lua()
        {
            return Ok(());
        }
        let now = host.now_ms();
        let interval = self.state.native.lua_anim_interval_ms.max(1);
        if now.saturating_sub(self.state.native.lua_anim_last_ms) < interval {
            return Ok(());
        }
        self.state.native.lua_anim_last_ms = now;
        let _ = self.start_lua_call("animation", vec![], LuaFrameKind::CallAnimation, host)?;
        Ok(())
    }

    /// Execute one sub-statement originating from `NSExec(...)`.
    /// Returns `Some(child_frame)` if the statement invokes a `luasub`.
    fn execute_from_lua_step(
        &mut self,
        raw: &str,
        host: &mut dyn HostServices,
        lua: &mut Lua,
    ) -> Result<Option<(LVal, Tokens, Vec<LVal>, LuaFrameKind)>> {
        let mut t = Tokens::new_forgiving(raw)?;
        let word = t.word()?;
        let forced_builtin = word.starts_with('_');
        let command = word.trim_start_matches('_').to_owned();
        if !forced_builtin && self.state.native.luasubs.contains(&command) {
            let func = find_global_ci_vm(lua, "NSCOM_", &command)?
                .with_context(|| format!("Lua function `NSCOM_{command}` is not defined"))?;
            return Ok(Some((func, t, vec![], LuaFrameKind::Sub)));
        }
        self.execute_parsed(&command, forced_builtin, &mut t, host)?;
        Ok(None)
    }

    /// Advance the active Lua coroutine stack by one step.
    pub(super) fn step_lua(&mut self, host: &mut dyn HostServices) -> Result<()> {
        let mut rt = self.lua.take().context("step_lua without Lua runtime")?;
        let res = (|| -> Result<()> {
            let Some(frame) = rt.stack.last_mut() else {
                return Ok(());
            };
            if let Some(stmt) = frame.pending_exec.pop_front() {
                if let Some((func, args, resume_vals, kind)) =
                    self.execute_from_lua_step(&stmt, host, &mut rt.vm)?
                {
                    rt.push_frame(func, args, resume_vals, kind)?;
                }
                return Ok(());
            }
            let thread_id = frame.thread_id;
            let resume_vals = std::mem::take(&mut frame.resume_values);
            let kind = frame.kind;
            let pushed_child;
            let outcome = {
                let mut bridge = Bridge {
                    vm: self,
                    host,
                    rt: LuaState {
                        stack: &mut rt.stack,
                        ogg: &mut rt.ogg,
                        nsd: &mut rt.nsd,
                        nsd_layers: &mut rt.nsd_layers,
                        files: &mut rt.files,
                        next_file_id: &mut rt.next_file_id,
                        file_meta: rt.file_meta,
                        last_okbox: &mut rt.last_okbox,
                        latched_click: &mut rt.latched_click,
                        buttons_down: rt.buttons_down,
                        pushed_child: None,
                    },
                };
                let r = rt.vm.resume(thread_id, resume_vals, &mut bridge)?;
                pushed_child = bridge.rt.pushed_child.take();
                r
            };
            if let Some((func, args, rvals, ckind)) = pushed_child {
                rt.push_frame(func, args, rvals, ckind)?;
                return Ok(());
            }
            match outcome {
                Ok(values) => {
                    if rt.vm.thread_status(thread_id) == CoStatus::Dead {
                        rt.stack.pop();
                        rt.sync_roots();
                        match kind {
                            LuaFrameKind::Init => {
                                // Original NScripter invokes `NSCALL_reset` once right after
                                // `system.lua` loads (initializing sound/sprite Lua tables).
                                if self.state.native.luacalls.contains("reset") {
                                    if let Some(f) = rt.find_global_ci("NSCALL_", "reset")? {
                                        rt.push_frame(
                                            f,
                                            Tokens { values: vec![], at: 0 },
                                            vec![],
                                            LuaFrameKind::CallReset,
                                        )?;
                                    }
                                }
                            }
                            LuaFrameKind::CallAnimation => {
                                if values.first().is_some_and(LVal::truthy) {
                                    self.flush(host)?;
                                }
                            }
                            LuaFrameKind::CallEnd => {
                                rt.end_called = true;
                                self.state.halted = true;
                            }
                            _ => {}
                        }
                    }
                }
                Err(err_val) => {
                    let msg = self.decode_lua_bytes(&err_val.display_in(rt.vm.dialect));
                    rt.stack.pop();
                    rt.sync_roots();
                    bail!("NScripter Lua runtime error: {msg}");
                }
            }
            Ok(())
        })();
        self.lua = Some(rt);
        res
    }

    pub(super) fn stop_lua_audio(&mut self, host: &mut dyn HostServices) {
        let lids = if let Some(rt) = self.lua.as_mut() {
            for ch in std::mem::take(&mut rt.ogg).into_keys() {
                let _ = host.submit_audio(
                    self.client,
                    AudioRequest::Stop {
                        channel: OGG_CHANNEL_BASE + ch,
                        fade_ms: 0.0,
                    },
                );
            }
            rt.nsd.clear();
            std::mem::take(&mut rt.nsd_layers).into_iter().collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        for lid in lids {
            self.remove_layer(lid);
        }
    }
}

fn find_global_ci_vm(vm: &Lua, prefix: &str, name: &str) -> Result<Option<LVal>> {
    let exact = format!("{prefix}{name}");
    let v = vm.global(&exact);
    if !v.is_nil() {
        return Ok(Some(v));
    }
    let lower = format!("{prefix}{}", name.to_ascii_lowercase());
    let v = vm.global(&lower);
    if !v.is_nil() {
        return Ok(Some(v));
    }
    let tbl = vm.table(vm.globals)?;
    for (k, val) in tbl.values() {
        if let Some(bytes) = k.as_bytes() {
            if let Ok(s) = std::str::from_utf8(bytes) {
                if s.eq_ignore_ascii_case(&exact) && !val.is_nil() {
                    return Ok(Some(val.clone()));
                }
            }
        }
    }
    Ok(None)
}
