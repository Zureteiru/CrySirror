// SPDX-License-Identifier: MPL-2.0
//! The two auxiliary interpreters are session-local. No OS or DLL bindings.
use super::*;
use crysirror_lua::{Lua, Value as L};
use crysirror_squirrel::{Callable, Interpreter};

const BUDGET: u64 = 200_000;
use crysirror_squirrel::Argument;
use std::{cell::RefCell, rc::Rc};

// Both 2021 guest registries export the same scalar script-variable accessors.
const BINDINGS: &[&str] = &[
    "newScriptInteger",
    "newScriptString",
    "setScriptInteger",
    "setScriptString",
    "getScriptInteger",
    "getScriptString",
    "variableExist",
    "variableErase",
    "getScreenWidth",
    "getScreenHeight",
];
#[derive(Default, Clone)]
struct Host(Rc<RefCell<ContextState>>);
#[derive(Default)]
struct ContextState {
    flow: Flow,
    canvas: [u32; 2],
}
impl Host {
    fn dispatch(&self, id: u32, args: &[Value]) -> Result<Value> {
        let mut state = self
            .0
            .try_borrow_mut()
            .context("recursive Whale guest binding")?;
        let name = *BINDINGS.get(id as usize).context("unknown Whale binding")?;
        if name == "getScreenWidth" || name == "getScreenHeight" {
            return Ok(state.canvas[usize::from(name == "getScreenHeight")].into());
        }
        let text = |i: usize| -> Result<String> {
            match args.get(i).context("missing variable argument")? {
                Value::String(s) => Ok(s.clone()),
                Value::Number(n) => Ok(n.to_string()),
                _ => bail!("expected string or integer in {name}"),
            }
        };
        let int = name.ends_with("Integer");
        let mut key = text(0)?;
        let f = &mut state.flow;
        if !key.starts_with(['%', '$']) && (int || name.ends_with("String")) {
            key.insert(0, if int { '%' } else { '$' });
        }
        match name {
            "variableExist" => Ok(i32::from(f.contains(&key)).into()),
            "variableErase" => {
                f.erase(&key);
                Ok(Value::Null)
            }
            "getScriptInteger" => Ok(f.value(&key)?.parse::<i32>()?.into()),
            "getScriptString" => Ok(f.value(&key)?.into()),
            _ => {
                let value = if name.starts_with("new") && args.len() == 1 {
                    if int { "0".into() } else { String::new() }
                } else {
                    text(1)?
                };
                let value = if int {
                    value.parse::<i32>()?.to_string()
                } else {
                    value
                };
                f.assign(&key, value)?;
                Ok(Value::Null)
            }
        }
    }
}
impl crysirror_lua::Host for Host {
    fn call(&mut self, _: &mut Lua, id: u32, args: Vec<L>) -> Result<Vec<L>> {
        let values = args
            .into_iter()
            .map(|v| {
                Ok(match v {
                    L::Int(n) => Value::from(n),
                    L::Str(s) => Value::from(std::str::from_utf8(&s)?),
                    L::Num(n) if n.is_finite() && n.fract() == 0. => Value::from(n as i64),
                    _ => bail!("Whale Lua arguments must be integers or strings"),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(match self.dispatch(id, &values)? {
            Value::String(s) => vec![L::str(&s)],
            Value::Number(n) => vec![L::Int(n.as_i64().context("integer binding")?)],
            Value::Null => vec![],
            _ => bail!("invalid Whale binding result"),
        })
    }
}
#[derive(Default)]
pub(super) struct Bridge {
    host: Host,
    lua: Option<Lua>,
    squ: Option<Interpreter>,
}
fn value(s: &str) -> Value {
    s.parse::<i32>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::from(s))
}
impl Bridge {
    pub fn active(&self) -> bool {
        self.lua.is_some() || self.squ.is_some()
    }
    fn lua(&mut self) -> Result<&mut Lua> {
        if self.lua.is_none() {
            let mut vm = Lua::new();
            vm.budget = BUDGET;
            for (i, name) in BINDINGS.iter().enumerate() {
                let f = vm.host_function(i as u32);
                vm.set_global(name, f)?;
            }
            self.lua = Some(vm);
        }
        Ok(self.lua.as_mut().unwrap())
    }
    fn squ(&mut self) -> Result<&mut Interpreter> {
        if self.squ.is_none() {
            let host = self.host.clone();
            let mut vm = Interpreter::with_bindings(move |id, args| {
                Ok(Argument::Owned(host.dispatch(id, &args)?))
            })?;
            for (i, name) in BINDINGS.iter().enumerate() {
                vm.bind(name, Argument::Host(i as u32))?
            }
            self.squ = Some(vm);
        }
        Ok(self.squ.as_mut().unwrap())
    }
    // Squirrel retains a 'static callback. Lend it the active frame only for
    // this synchronous invocation, returning ownership even on script errors.
    pub fn scoped<T>(
        &mut self,
        flow: &mut Flow,
        canvas: [u32; 2],
        call: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        self.host.0.replace(ContextState {
            flow: std::mem::take(flow),
            canvas,
        });
        let result = call(self);
        *flow = std::mem::take(&mut self.host.0.borrow_mut().flow);
        result
    }
    pub fn run(&mut self, lua: bool, src: &str) -> Result<()> {
        ensure!(src.len() <= 1 << 20, "script size limit");
        if lua {
            let mut host = self.host.clone();
            let vm = self.lua()?;
            let f = vm.load_any(src.as_bytes(), "whale")?;
            vm.call(&f, vec![], &mut host)?;
        } else {
            self.squ()?.eval(src, BUDGET)?
        }
        Ok(())
    }
    pub fn invoke(&mut self, lua: bool, name: &str, args: &[String]) -> Result<String> {
        let result = if lua {
            let mut host = self.host.clone();
            let vm = self.lua()?;
            let f = vm.global(name);
            let params = args
                .iter()
                .map(|s| {
                    s.parse::<i32>()
                        .map(|n| L::Int(n.into()))
                        .unwrap_or_else(|_| L::str(s))
                })
                .collect();
            match vm
                .call(&f, params, &mut host)?
                .into_iter()
                .next()
                .unwrap_or_default()
            {
                L::Nil => String::new(),
                L::Int(n) => n.to_string(),
                L::Num(n) => n.to_string(),
                L::Bool(v) => u8::from(v).to_string(),
                L::Str(s) => std::str::from_utf8(&s)?.into(),
                _ => bail!("expected scalar Lua return"),
            }
        } else {
            let args = args.iter().map(|s| value(s)).collect::<Vec<_>>();
            match self.squ()?.invoke(Callable::Global(name), &args, BUDGET)? {
                Value::Null => String::new(),
                Value::String(s) => s,
                Value::Bool(v) => u8::from(v).to_string(),
                Value::Number(n) => n.to_string(),
                _ => bail!("expected scalar Squirrel return"),
            }
        };
        ensure!(result.len() <= 65536, "guest result length");
        Ok(result)
    }
}
