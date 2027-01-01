// SPDX-License-Identifier: MPL-2.0
//! Unknown string escapes follow the dialect: Lua 5.1 and LuaJIT keep the
//! backslash (the `luaX_lex` default arm), Lua 5.2+ rejects the sequence.
use crysirror_lua::{Dialect, Host, Lua, Value};

struct Capture(Vec<u8>);
impl Host for Capture {
    fn call(&mut self, _: &mut Lua, id: u32, _: Vec<Value>) -> anyhow::Result<Vec<Value>> {
        anyhow::bail!("no host function {id}")
    }
    fn print(&mut self, text: &[u8]) {
        self.0.extend_from_slice(text);
        self.0.push(b'\n');
    }
}

fn run(dialect: Dialect, source: &[u8]) -> anyhow::Result<String> {
    let mut lua = Lua::with_dialect(dialect);
    let function = lua.load_any(source, "@escapes.lua")?;
    let mut out = Capture(Vec::new());
    lua.call(&function, vec![], &mut out)?;
    Ok(String::from_utf8_lossy(&out.0).into_owned())
}

#[test]
fn lua51_keeps_unknown_escapes_literally() {
    let source = br#"print("a\!b\&c")"#;
    assert_eq!(run(Dialect::Lua51, source).unwrap(), "a\\!b\\&c\n");
    assert_eq!(run(Dialect::LuaJit, source).unwrap(), "a\\!b\\&c\n");
}

#[test]
fn lua53_rejects_unknown_escapes() {
    let error = format!("{:#}", run(Dialect::Lua53, br#"print("a\!b")"#).unwrap_err());
    assert!(error.contains("invalid escape"), "{error}");
}

#[test]
fn sjis_string_literals_and_percent_q_preserve_trail_backslash() {
    let mut lua = Lua::with_dialect(Dialect::Lua51);
    lua.sjis = true;
    // CP932: 0x81 0x5C is em-dash (trail byte is backslash), 0x95 0x5C is '表'.
    let mut src = Vec::new();
    src.extend_from_slice(b"local a = \"\x81\\\"\n");
    src.extend_from_slice(b"local b = \"\x95\\\x8e\xa6\"\n");
    src.extend_from_slice(b"local q = string.format('%q', b)\n");
    src.extend_from_slice(b"local r = loadstring('return ' .. q)()\n");
    src.extend_from_slice(b"return #a, a == \"\x81\\\", r == b\n");
    let chunk = lua.compile(&src, "@sjis.lua").unwrap();
    let mut host = Capture(Vec::new());
    let res = lua.call(&chunk, vec![], &mut host).unwrap();
    assert_eq!(res[0].as_i64(), Some(2));
    assert_eq!(res[1].truthy(), true);
    assert_eq!(res[2].truthy(), true);
}

#[test]
fn host_function_can_yield_and_resume_in_coroutine() {
    struct YieldHost;
    impl Host for YieldHost {
        fn call(&mut self, lua: &mut Lua, id: u32, args: Vec<Value>) -> anyhow::Result<Vec<Value>> {
            assert_eq!(id, 1);
            lua.request_yield(args)?;
            Ok(vec![])
        }
    }
    let mut lua = Lua::with_dialect(Dialect::Lua51);
    let pause = lua.host_function(1);
    lua.set_global("pause", pause).unwrap();
    let chunk = lua
        .compile(b"local x = pause(10)\nreturn x + pause(20)\n", "@yield.lua")
        .unwrap();
    let Value::Thread(co) = lua.create_thread(chunk) else { unreachable!() };
    let mut host = YieldHost;
    let r1 = lua.resume(co, vec![], &mut host).unwrap().unwrap();
    assert_eq!(r1[0].as_i64(), Some(10));
    let r2 = lua.resume(co, vec![Value::Num(3.0)], &mut host).unwrap().unwrap();
    assert_eq!(r2[0].as_i64(), Some(20));
    let r3 = lua.resume(co, vec![Value::Num(4.0)], &mut host).unwrap().unwrap();
    assert_eq!(r3[0].as_i64(), Some(7));
}

#[test]
fn module_is_the_environment_of_its_chunk() {
    let mut lua = Lua::with_dialect(Dialect::Lua51);
    let mut host = Capture(Vec::new());
    let chunk = lua
        .compile(
            b"module('tools.text', package.seeall)\nlocal function mark(s) return '<' .. s .. '>' end\nfunction quote(s) return mark(tostring(s)) end\nlimit = 7",
            "@text.lua",
        )
        .unwrap();
    lua.call(&chunk, vec![], &mut host).unwrap();
    let chunk = lua
        .compile(b"return tools.text.quote(5), tools.text.limit, quote == nil, limit == nil, package.loaded['tools.text'] == tools.text", "@main.lua")
        .unwrap();
    let values = lua.call(&chunk, vec![], &mut host).unwrap();
    assert_eq!(values[0].as_bytes(), Some(&b"<5>"[..]));
    assert_eq!(values[1].as_i64(), Some(7));
    assert!(values[2..].iter().all(|v| matches!(v, Value::Bool(true))), "{values:?}");
}
