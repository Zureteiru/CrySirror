// SPDX-License-Identifier: MPL-2.0
//! 00447dd8 / 0044b05c background loop, 00447070 / 0044a2f4 EFFECT.S.
//! Keep the animation clock separate from the foreground scenario wait.
use super::*;

#[derive(Serialize, Deserialize)]
enum Frame {
    Image(String),
    Offset { at: [i32; 2], mix: u16 },
}
#[derive(Serialize, Deserialize)]
pub(super) struct Background {
    frames: Vec<Frame>,
    order: Vec<usize>,
    start: u64,
    interval: u64,
    index: usize,
    once: bool,
}
impl Background {
    pub fn valid(&self) -> bool {
        (1..=32).contains(&self.frames.len())
            && (1..=128).contains(&self.order.len())
            && self.index < self.order.len()
            && self.interval > 0
            && self.interval <= u64::from(u32::MAX) * 30
            && self.order.iter().all(|n| *n < self.frames.len())
            && self.frames.iter().all(|frame| match frame {
                Frame::Image(path) => path
                    .strip_prefix("gra/")
                    .is_some_and(|n| component(n).is_ok()),
                Frame::Offset { at: [x, y], mix } => {
                    x.unsigned_abs() <= 800 && y.unsigned_abs() <= 600 && *mix <= 256
                }
            })
    }
    fn parse(raw: &str, now: u64) -> Result<Self> {
        let mut args = raw.split(',').map(str::trim).peekable();
        let offsets = args.peek().is_some_and(|s| s.eq_ignore_ascii_case("OFS"));
        if offsets {
            args.next();
        }
        let interval = u64::from(
            args.next()
                .context("missing bg_anim interval")?
                .parse::<u32>()?,
        ) * 30;
        let mut frames = Vec::new();
        let mut order = Vec::new();
        let mut once = false;
        while let Some(arg) = args.next() {
            if let Some(indices) = arg.strip_prefix(['#', '>']) {
                once = arg.starts_with('>');
                ensure!(
                    !indices.is_empty() && indices.len() <= 128 && args.next().is_none(),
                    "invalid Marble bg_anim sequence"
                );
                for ch in indices.chars() {
                    order.push(ch.to_digit(36).context("invalid Marble frame index")? as usize);
                }
                break;
            }
            ensure!(frames.len() < 32, "Marble bg_anim frame count");
            if offsets {
                let x = args.next().context("missing bg_anim X")?.parse()?;
                let y = args.next().context("missing bg_anim Y")?.parse()?;
                frames.push(Frame::Offset {
                    at: [x, y],
                    mix: arg.parse()?,
                });
            } else {
                frames.push(Frame::Image(format!("gra/{}", component(arg)?)));
            }
        }
        if order.is_empty() {
            order.extend(0..frames.len());
        }
        let this = Self {
            frames,
            order,
            interval,
            start: now,
            index: 0,
            once,
        };
        ensure!(this.valid(), "invalid Marble background animation");
        Ok(this)
    }
    fn frame(&self) -> &Frame {
        &self.frames[self.order[self.index]]
    }
    pub fn draw(
        &self,
        asset: Option<&str>,
        put: &mut impl FnMut(u32, [i32; 4], Option<serde_json::Value>),
    ) {
        if let Frame::Offset { at: [x, y], mix } = self.frame()
            && let Some(path) = asset
        {
            put(
                188,
                [*x, *y, 800, 600],
                Some(json!({"kind":"image","asset":path})),
            );
            if *mix > 0 {
                put(
                    189,
                    [0, 0, 800, 600],
                    Some(json!({"kind":"image","asset":path,"tint":[255,255,255,(*mix).min(255)]})),
                );
            }
        }
    }
    pub fn image(&self) -> Option<&str> {
        match self.frame() {
            Frame::Image(name) => Some(name),
            Frame::Offset { .. } => None,
        }
    }
    pub fn advance(&mut self, now: u64) -> (bool, Option<u64>) {
        let elapsed = now.saturating_sub(self.start);
        let step = elapsed / self.interval;
        if self.once && step >= self.order.len() as u64 {
            return (true, None);
        }
        let index = (step % self.order.len() as u64) as usize;
        let changed = index != self.index;
        self.index = index;
        (
            changed,
            Some(now.saturating_add(self.interval - elapsed % self.interval)),
        )
    }
}
impl State {
    pub(super) fn bg_anim(&mut self, arg: &str, now: u64) -> Result<()> {
        if arg.eq_ignore_ascii_case("END") || arg.eq_ignore_ascii_case("RELEASE") {
            if let Some(bg) = self.bg_anim.take()
                && arg.eq_ignore_ascii_case("END")
                && let Some(asset) = bg.image()
            {
                self.image = Some(asset.to_owned());
            }
        } else {
            let bg = Background::parse(arg, now)?;
            ensure!(
                self.image.is_some()
                    || !bg.frames.iter().any(|f| matches!(f, Frame::Offset { .. })),
                "bg_anim OFS requires a background"
            );
            self.bg_anim = Some(bg);
        }
        Ok(())
    }
}
impl Player {
    pub(super) fn bg_tick(&mut self, now: u64) -> Option<VmYield> {
        let bg = self.state.bg_anim.as_mut()?;
        let (changed, next) = bg.advance(now);
        self.dirty |= changed;
        if let Some(next) = next {
            if bg.once {
                return Some(VmYield::WaitUntil(next));
            }
        } else {
            bg.index = bg.order.len() - 1;
            if let Some(name) = bg.image() {
                self.state.image = Some(name.to_owned());
            }
            self.state.bg_anim = None;
        }
        None
    }
    pub(super) fn wake_background(&mut self, now: u64, status: VmYield) -> VmYield {
        if !matches!(status, VmYield::WaitUntil(_) | VmYield::WaitForInput) {
            return status;
        }
        if let Some(bg) = &mut self.state.bg_anim {
            let (_, Some(next)) = bg.advance(now) else {
                return status;
            };
            return VmYield::WaitUntil(match status {
                VmYield::WaitUntil(end) => end.min(next),
                _ => next,
            });
        }
        status
    }
}

#[derive(Serialize, Deserialize)]
enum Visual {
    Restore,
    Negative,
    Shift([i16; 2]),
    Flash([u8; 4]),
}
#[derive(Serialize, Deserialize)]
pub(super) struct Effects {
    list: Vec<(u64, Visual)>,
    index: usize,
}
impl Effects {
    pub fn valid(&self) -> bool {
        (1..=200).contains(&self.list.len())
            && self.index < self.list.len()
            && self.list.windows(2).all(|w| w[0].0 <= w[1].0)
    }
    pub fn parse(script: &Script, label: &str, mut at: u64) -> Result<Self> {
        let mut list = Vec::new();
        let mut add = |duration: &str, v: Visual| -> Result<()> {
            ensure!(list.len() < 200, "Marble EFFECT event limit");
            at = at.saturating_add(u64::from(duration.parse::<u32>()?));
            list.push((at, v));
            Ok(())
        };
        for line in script
            .lines
            .iter()
            .skip(script.label(label)?)
            .take_while(|s| !s.starts_with(':'))
        {
            if line.is_empty() || line.starts_with(';') {
                continue;
            }
            let args = line.split(',').map(str::trim).collect::<Vec<_>>();
            match args[0] {
                "S" => {
                    ensure!(
                        args.len() >= 4 && args.len() % 2 == 0,
                        "invalid Marble EFFECT offsets"
                    );
                    for p in args[2..].chunks_exact(2) {
                        add(args[1], Visual::Shift([p[0].parse()?, p[1].parse()?]))?;
                    }
                }
                "N" => {
                    ensure!(args.len() >= 2, "missing negative duration");
                    for (i, ms) in args[1..].iter().enumerate() {
                        add(
                            ms,
                            if i % 2 == 0 {
                                Visual::Negative
                            } else {
                                Visual::Restore
                            },
                        )?;
                    }
                }
                _ if line.starts_with('F') => {
                    ensure!(args.len() % 2 == 0, "invalid Marble EFFECT flash");
                    for pair in args.chunks_exact(2) {
                        let raw = pair[0]
                            .strip_prefix('F')
                            .context("missing EFFECT flash code")?;
                        let v = match raw.len() {
                            0 => Visual::Restore,
                            3 | 4 if raw.is_ascii() => {
                                let mut rgba = color(&format!("S{}", &raw[..3]))?;
                                if raw.len() == 4 {
                                    rgba[3] = color(&format!("S00{}", &raw[3..]))?[2];
                                }
                                Visual::Flash(rgba)
                            }
                            _ => bail!("invalid Marble EFFECT flash code"),
                        };
                        add(pair[1], v)?;
                    }
                }
                _ => bail!("unsupported Marble EFFECT record {:?}", args[0]),
            }
        }
        ensure!(!list.is_empty(), "empty Marble EFFECT section");
        Ok(Self { list, index: 0 })
    }
    pub fn advance(&mut self, now: u64) -> Option<u64> {
        while let Some((at, _)) = self.list.get(self.index) {
            if *at > now {
                return Some(*at);
            }
            self.index += 1;
        }
        None
    }
    pub fn draw(&self, ops: &mut Vec<serde_json::Value>) {
        match self.list[self.index].1 {
            Visual::Restore=>(),
            Visual::Negative=>for op in ops{op["layer"]["filter"]["invert"]=json!(1.0);},
            Visual::Flash(color)=>ops.push(json!({"op":"put","layer":{"id":196,"order":[498,0],"rect":[0,0,800,600],"paint":{"kind":"solid","color":color}}})),
            Visual::Shift([x,y])=>for op in ops{
                for (axis,value) in [x,y].into_iter().enumerate(){
                    let v=&mut op["layer"]["rect"][axis];
                    *v=json!((v.as_i64().unwrap_or(0)as i32).wrapping_add(value.into()));
                }
            }
        }
    }
}
