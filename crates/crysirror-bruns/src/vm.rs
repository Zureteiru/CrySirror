// SPDX-License-Identifier: MPL-2.0
//! Bruns A3 evaluator. One PC unit is one top-level statement. Expressions
//! complete inside the owning instruction, before host actions become visible.
use super::*;
use a3::{Expr, MAX_LOCALS, Program, Statement};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Value {
    Int(i32),
    Text(String),
}
impl Value {
    pub fn int(&self) -> i32 {
        if let Self::Int(n) = self { *n } else { 0 }
    }
    fn id(&self) -> i32 {
        if let Self::Int(n) = self { *n } else { -1 }
    }
    fn truth(&self) -> bool {
        match self {
            Self::Int(n) => *n != 0,
            Self::Text(s) => !s.is_empty(),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Frame {
    pub scene: i32,
    pub sub: bool,
    pub number: i32,
    pub pc: usize,
    locals: Option<Vec<i32>>,
}
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct State {
    pub config: Config,
    pub frame: Frame,
    stack: Vec<Frame>,
    pending_jump: Option<i32>,
    pub acc: i32,
    pub reflag: i32,
    banks: [Vec<i32>; 3],
    result: Value,
    pub message: String,
    pub read_marks: std::collections::BTreeSet<(i32, i32)>,
    pub services: userfunc::Services,
    #[serde(default)]
    pub profile: profile::Profile,
    #[serde(default)]
    pub visual: visual::Presentation,
    pub waiting: bool,
    pub down: u64,
    pub halted: bool,
}

pub(crate) enum Action {
    Continue,
    User(Vec<Value>),
    Halt,
}
const MAX_STACK: usize = 128;
const MAX_CELLS: usize = 1 << 20;
impl State {
    pub fn new(config: Config) -> Self {
        Self {
            frame: Frame {
                scene: config.scene,
                number: config.set,
                ..Default::default()
            },
            config,
            stack: Vec::new(),
            pending_jump: None,
            acc: 0,
            reflag: 0,
            banks: Default::default(),
            result: Value::Int(0),
            message: String::new(),
            read_marks: Default::default(),
            services: userfunc::Services::new(),
            profile: Default::default(),
            visual: Default::default(),
            waiting: false,
            down: 0,
            halted: false,
        }
    }
    pub fn write_word(&mut self, index: i32, value: i32) -> Result<()> {
        if index < 0 {
            return Ok(());
        }
        let i = index as usize;
        ensure!(i < MAX_CELLS, "Bruns word index limit");
        let words = &mut self.banks[2];
        if i >= words.len() {
            words.resize(i + 1, 0);
        }
        words[i] = value;
        Ok(())
    }
    fn live_locals(&self) -> usize {
        self.stack
            .iter()
            .chain([&self.frame])
            .filter_map(|v| v.locals.as_ref())
            .map(Vec::len)
            .sum()
    }
    pub fn valid(&self) -> bool {
        self.stack.len() <= MAX_STACK
            && self.live_locals() <= MAX_CELLS
            && self.stack.iter().chain([&self.frame]).all(|v| {
                v.scene >= 0
                    && v.number >= 0
                    && v.locals.as_ref().is_none_or(|l| l.len() <= MAX_LOCALS)
            })
            && self.banks.iter().all(|v| v.len() <= MAX_CELLS)
            && self.services.valid()
            && self.profile.valid()
            && self.visual.valid()
            && self.message.len() <= userfunc::MAX_MESSAGE
            && self.read_marks.len() <= MAX_CELLS
    }
    fn eval(&mut self, e: &Expr) -> Result<Value> {
        let (code, args) = match e {
            Expr::Const(v) => return Ok(v.clone()),
            Expr::Op(n, v) => (*n, v),
        };
        let int = |v: i32| Ok(Value::Int(v));
        match code {
            16 => int(self.eval(&args[0])?.int().wrapping_neg()),
            17 => int(!self.eval(&args[0])?.int()),
            18 => int((!self.eval(&args[0])?.truth()) as i32),
            22 | 23 => {
                // x86 IDIV evaluates the divisor first. The zero path
                // deliberately suppresses evaluation of the dividend.
                let y = self.eval(&args[1])?.int();
                if y == 0 {
                    return int(0);
                }
                let x = self.eval(&args[0])?.int();
                ensure!((x, y) != (i32::MIN, -1), "Bruns signed division overflow");
                int(if code == 22 { x / y } else { x % y })
            }
            36 => int((self.eval(&args[0])?.truth() && self.eval(&args[1])?.truth()) as i32),
            37 => int((self.eval(&args[0])?.truth() || self.eval(&args[1])?.truth()) as i32),
            19..=38 => {
                let a = self.eval(&args[0])?;
                let b = self.eval(&args[1])?;
                let (x, y) = (a.int(), b.int());
                int(match code {
                    19 => x.wrapping_add(y),
                    20 => x.wrapping_sub(y),
                    21 => x.wrapping_mul(y),
                    24 => x.wrapping_shl(y as u32),
                    25 => x.wrapping_shr(y as u32),
                    26 => (x as u32).wrapping_shr(y as u32) as i32,
                    27 => (x < y) as i32,
                    28 => (x > y) as i32,
                    29 => (x <= y) as i32,
                    30 => (x >= y) as i32,
                    31 => (a == b) as i32,
                    32 => (a != b) as i32,
                    33 => x & y,
                    34 => x | y,
                    35 => x ^ y,
                    38 => (a.truth() ^ b.truth()) as i32,
                    _ => unreachable!(),
                })
            }
            39 => {
                if self.eval(&args[0])?.truth() {
                    self.eval(&args[1])
                } else {
                    self.eval(&args[2])
                }
            }
            40 => int(self.acc),
            41 => int(self.reflag),
            42 => int(self.frame.scene),
            47 | 48 | 53 | 54 | 59 | 60 => {
                let n = if code <= 48 {
                    Some(self.eval(&args[0])?.int())
                } else {
                    None
                };
                let slot = if code % 2 == 1 {
                    &mut self.acc
                } else {
                    &mut self.reflag
                };
                *slot = n.unwrap_or_else(|| slot.wrapping_add(if code < 59 { 1 } else { -1 }));
                int(*slot)
            }
            43..=46 | 49..=52 | 55..=58 | 61..=64 => {
                let i = self.eval(&args[0])?.int();
                let op = (code - 43) / 6;
                let bank = usize::from((code - 43) % 6);
                let n = if op == 1 {
                    self.eval(&args[1])?.int()
                } else {
                    0
                };
                if i < 0 {
                    return int(0);
                }
                let i = i as usize;
                let local = bank == 3;
                let v = if local {
                    self.frame.locals.as_mut().context("missing locals")?
                } else {
                    &mut self.banks[bank]
                };
                if i >= v.len() {
                    if op == 0 || (local && op != 1) {
                        return int(0);
                    }
                    ensure!(
                        i < if local { MAX_LOCALS } else { MAX_CELLS },
                        "A3 variable limit"
                    );
                    v.resize(i + 1, 0);
                }
                v[i] = match op {
                    0 => v[i],
                    1 => n,
                    2 => v[i].wrapping_add(1),
                    3 => v[i].wrapping_sub(1),
                    _ => unreachable!(),
                };
                int(v[i])
            }
            _ => bail!("invalid A3 expression code {code}"),
        }
    }
    pub fn system_scene(&mut self, scene: i32) {
        self.frame = Frame {
            scene,
            ..Default::default()
        };
        self.stack.clear();
        self.pending_jump = None;
        self.result = Value::Int(0);
        self.waiting = false;
        self.halted = false;
        self.services.wait = None;
    }
    fn call(&mut self, scene: i32, sub: i32) -> Result<()> {
        ensure!(scene >= 0 && sub >= 0, "invalid A3 program/sub number");
        ensure!(
            self.stack.len() < MAX_STACK && self.live_locals() <= MAX_CELLS,
            "A3 call stack limit"
        );
        let next = Frame {
            scene,
            sub: true,
            number: sub,
            ..Default::default()
        };
        self.stack.push(std::mem::replace(&mut self.frame, next));
        Ok(())
    }
    fn leave(&mut self) -> Action {
        if let Some(caller) = self.stack.pop() {
            self.frame = caller;
        } else if let Some(scene) = self.pending_jump.take() {
            self.frame = Frame {
                scene,
                ..Default::default()
            };
        } else {
            self.halted = true;
            return Action::Halt;
        }
        Action::Continue
    }
    pub fn step(&mut self, program: &Program) -> Result<Action> {
        use Statement::*;
        let routine = program
            .0
            .get(&(self.frame.sub, self.frame.number))
            .with_context(|| {
                format!(
                    "missing A3 {} {}",
                    if self.frame.sub { "sub" } else { "set" },
                    self.frame.number
                )
            })?;
        if self.frame.locals.is_none() {
            ensure!(
                self.live_locals() + routine.locals <= MAX_CELLS,
                "A3 local variable limit"
            );
            self.frame.locals = Some(vec![0; routine.locals]);
        }
        let pc = self.frame.pc;
        let Some(stmt) = routine.code.get(pc) else {
            ensure!(pc == routine.code.len(), "invalid A3 PC {pc}");
            return Ok(self.leave());
        };
        self.frame.pc += 1;
        let target = |n: &i32| {
            routine
                .labels
                .get(n)
                .copied()
                .with_context(|| format!("missing A3 label {n}"))
        };
        match stmt {
            Eval(e, save) => {
                let value = self.eval(e)?;
                if *save {
                    self.result = value;
                }
            }
            Branch(when, label) => {
                if when.is_none_or(|v| v == self.result.truth()) {
                    self.frame.pc = target(label)?;
                }
            }
            Switch(cases, other) => {
                self.frame.pc = target(cases.get(&self.result.int()).unwrap_or(other))?;
            }
            Label(_) => {}
            Jump(e) => {
                let n = self.eval(e)?.id();
                self.pending_jump = (n >= 0).then_some(n);
            }
            Return => return Ok(self.leave()),
            Far(p, s) => {
                let scene = self.eval(p)?.id();
                let sub = self.eval(s)?.id();
                self.call(scene, sub)?;
            }
            Sub(s) => {
                let sub = self.eval(s)?.id();
                self.call(self.frame.scene, sub)?;
            }
            User(expressions) => {
                let values = expressions
                    .iter()
                    .map(|v| self.eval(v))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(Action::User(values));
            }
        }
        Ok(Action::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn state() -> State {
        State::new(Config {
            scene: 0,
            set: 0,
            directory: "scene".into(),
            canvas: [640, 480],
            settings: Default::default(),
        })
    }
    fn run(s: &mut State, src: &str) -> Result<()> {
        let p = a3::parse(src.as_bytes())?;
        for _ in 0..512 {
            match s.step(&p)? {
                Action::Halt => return Ok(()),
                Action::User(v) => {
                    userfunc::dispatch(s, &v)?;
                    if s.waiting {
                        return Ok(());
                    }
                }
                Action::Continue => {}
            }
        }
        bail!("fixture did not terminate")
    }
    fn eval(exp: &str) -> Value {
        let mut s = state();
        run(&mut s, &format!("(a3:define-set (0 0) (a3:eval {exp}))")).unwrap();
        s.result
    }
    #[test]
    fn arithmetic_and_effect_order() {
        for (op, v) in [
            ("add", 12),
            ("sub", 6),
            ("mul", 27),
            ("div", 3),
            ("mod", 0),
            ("shift-left", 72),
            ("shift-right", 1),
            ("shift-right-unsigned", 1),
            ("less?", 0),
            ("great?", 1),
            ("less-equal?", 0),
            ("great-equal?", 1),
            ("equal?", 0),
            ("not-equal?", 1),
            ("bit-and", 1),
            ("bit-or", 11),
            ("bit-xor", 10),
            ("logical-and", 1),
            ("logical-or", 1),
            ("logical-xor", 0),
        ] {
            assert_eq!(eval(&format!("(a3:bop-{op} 9 3)")), Value::Int(v), "{op}");
        }
        for (op, v) in [("minus", -3), ("bitwise-not", -4), ("boolean-not", 0)] {
            assert_eq!(eval(&format!("(a3:{op} 3)")), Value::Int(v));
        }
        assert_eq!(eval("(a3:bop-equal? \"x\" \"x\")"), Value::Int(1));
        assert_eq!(eval("(a3:bop-equal? 0 \"\")"), Value::Int(0));
        assert_eq!(
            eval("(a3:bop-shift-right-unsigned -1 33)"),
            Value::Int(i32::MAX)
        );
        assert_eq!(eval("(a3:bop-shift-right -1 33)"), Value::Int(-1));
        assert_eq!(eval("(a3:bop-add 2147483647 1)"), Value::Int(i32::MIN));
        assert_eq!(
            eval("(a3:three-op 1 \"yes\" (a3:pre-incr-acc))"),
            Value::Text("yes".into())
        );
        let mut s = state();
        run(
            &mut s,
            "(a3:define-set (0 0)
            (a3:eval (a3:bop-div (a3:pre-incr-acc) 0))
            (a3:eval (a3:bop-mod (a3:pre-incr-acc) 0))
            (a3:eval (a3:bop-logical-and 0 (a3:pre-incr-acc)))
            (a3:eval (a3:bop-logical-or 1 (a3:pre-incr-acc))))",
        )
        .unwrap();
        assert_eq!(s.acc, 0);
    }
    #[test]
    fn all_register_variants() {
        for (bank, index) in [
            ("acc", ""),
            ("reflag", ""),
            ("bit", " 3"),
            ("flag", " 3"),
            ("word", " 3"),
            ("local", " 3"),
        ] {
            let mut s = state();
            run(
                &mut s,
                &format!(
                    "(a3:define-set (0 4)
                (a3:eval (a3:assign-{bank}{index} 300))
                (a3:eval (a3:pre-incr-{bank}{index}))
                (a3:eval (a3:pre-decr-{bank}{index}))
                (a3:eval (a3:idref-{bank}{index})))"
                ),
            )
            .unwrap();
            assert_eq!(s.result, Value::Int(300));
        }
        assert_eq!(eval("(a3:idref-sce)"), Value::Int(0));
        assert_eq!(eval("(a3:idref-local -1)"), Value::Int(0));
        assert_eq!(eval("(a3:pre-incr-local 0)"), Value::Int(0));
    }
    #[test]
    fn calls_labels_saved_result_and_deferred_jump() {
        let src = "(a3:define-set (0 1)
            (a3:eval (a3:assign-local 0 8))
            (a3:eval-noeffect (a3:assign-acc 0))
            (a3:if 1) (a3:return)
            (a3:label 1) (a3:call-sub 2)
            (a3:eval (a3:idref-local 0))
            (a3:switch (8 3) (otherwise 5))
            (a3:label 3) (a3:goto 4)
            (a3:label 5) (a3:return)
            (a3:label 4) (a3:call-far 1 6)
            (a3:eval 0) (a3:ifnot 7) (a3:return)
            (a3:label 7) (a3:jump 2) (a3:eval (a3:pre-incr-acc)))
            (a3:define-sub (2 1) (a3:eval (a3:assign-local 0 9)) (a3:return))
            (a3:define-sub (6 0) (a3:eval (a3:assign-acc (a3:idref-sce))))";
        let p = a3::parse(src.as_bytes()).unwrap();
        let mut s = state();
        for _ in 0..64 {
            if s.frame.scene == 2 {
                break;
            }
            s.step(&p).unwrap();
        }
        assert_eq!(
            (s.frame.scene, s.frame.number, s.frame.pc, s.acc),
            (2, 0, 0, 2)
        );
        assert!(s.stack.is_empty());
    }
    #[test]
    fn waits_and_serialized_continuation() {
        let src = "(a3:define-set (0 0)
            (a3:call-user-func 2020)
            (a3:send-string \"One\" 1) (a3:send-string wait-e -1)
            (a3:send-string clear -1) (a3:send-string \"Two\" 2)
            (a3:send-string wait-w -1) (a3:return))";
        let mut s = state();
        run(&mut s, src).unwrap();
        assert!(s.waiting);
        assert_eq!(s.message, "One");
        let bytes = serde_json::to_vec(&s).unwrap();
        let mut restored: State = serde_json::from_slice(&bytes).unwrap();
        restored.waiting = false;
        run(&mut restored, src).unwrap();
        assert_eq!(restored.message, "Two");
        assert_eq!(restored.read_marks.len(), 2);
        assert!(restored.waiting);
        restored.waiting = false;
        run(&mut restored, src).unwrap();
        assert!(restored.halted);
    }
    #[test]
    fn malformed_forms_fail_before_execution() {
        for s in [
            "EENZ",
            "EENC",
            "(a3:define-set (0 1000000))",
            "(a3:define-set (0 0) (a3:eval (a3:bop-add 1)))",
            "(a3:define-set (0 0) (a3:unknown 1))",
            "(a3:define-set (0 0) (a3:eval \"abc))",
        ] {
            assert!(a3::parse(s.as_bytes()).is_err(), "{s}");
        }
        for s in [
            "(a3:goto 42)",
            "(a3:call-user-func 1005)",
            "(a3:call-user-func 1001)",
            "(a3:eval (a3:assign-bit 2147483647 2))",
        ] {
            assert!(run(&mut state(), &format!("(a3:define-set (0 0) {s})")).is_err());
        }
        assert!(a3::parse("(".repeat(10000).as_bytes()).is_err());
    }
}
