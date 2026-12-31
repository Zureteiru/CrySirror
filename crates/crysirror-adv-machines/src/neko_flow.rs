// SPDX-License-Identifier: MPL-2.0
//! ADVScript2 flow factory. Ordinals address native std::map keys, not file order.
use super::*;
use crate::scene::{Layers, Scene};
use crysirror_core::service::{InputFrame, buttons};
use serde_json::json;

#[path = "neko_flow_credits.rs"]
mod credits;
#[path = "neko_flow_native.rs"]
mod native;
pub(super) use native::{Chapter, Route};
#[path = "neko_flow_select.rs"]
mod select;
use credits::Credits;
use select::Selection;

#[derive(Default)]
pub(super) struct Macros([Vec<u32>; 2]);

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Flags {
    banks: [BTreeMap<u32, i32>; 2],
    scenario_status: Option<u32>,
    #[serde(default)]
    modal: Option<Modal>,
    #[serde(default)]
    no_exit_confirmation: bool,
    #[serde(default)]
    no_load_confirmation: bool,
    #[serde(default)]
    no_help: bool,
}

impl Flags {
    pub(super) fn scenario(&self, index: u32) -> i32 {
        self.banks[1].get(&index).copied().unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize)]
enum Modal {
    Select(Selection),
    Credits(Credits),
    Return {
        view: bool,
        frames: u32,
    },
    ExternalScene {
        definition: String,
        mode: i32,
        frames: u32,
    },
}

impl Script {
    pub(super) fn flow_step(&self, id: u32, node: &Node, s: &mut State) -> Result<Output> {
        let a = &node.args;
        let flags = &mut s.neko.flags;
        ensure!(flags.modal.is_none(), "Neko flow reentered a modal scene");
        match node.op {
            // CTalkEnd 45EEE0. With a nonzero mode the timer is the
            // transition *into* scene 5, not the duration of the roll.
            2 if a[0] != 0 => {
                let frames = a[1]
                    .checked_mul(60)
                    .filter(|&x| x >= 0)
                    .context("invalid staff roll transition")?
                    / 1000;
                flags.modal = Some(Modal::Credits(Credits::new(frames as u32)));
                s.scene.dirty = true;
                Ok(Output::NekoCredits)
            }
            // CTalkEnd 45EF49 switches the outer scene to 28 in 30 ticks.
            // CViewTalkEnd 45EFD0 -> 408000 queues a separate replay exit.
            2 | 22 => {
                let view = node.op == 22;
                if view {
                    s.neko.play_view = false;
                }
                flags.modal = Some(Modal::Return { view, frames: 0 });
                s.scene.dirty = true;
                Ok(Output::Frame)
            }
            3 | 20 => {
                let path = sjis(&self.bytes[node.strings[1].clone()])?.replace('\\', "/");
                VfsPath::new(Mount::Asset, &path)?;
                let selection = if node.op == 3 {
                    Selection::new(a)?
                } else {
                    let index = self.macros.resolve(0, a[0])?;
                    Selection::view(flags.banks[0].get(&index).copied().unwrap_or_default())
                };
                // Bind the two native buttons to the same successor. The
                // subsequent CResultSelect reads their zero-based UI index.
                ensure!(s.scene.choices.is_empty(), "stale Neko choices");
                for _ in 0..2 {
                    s.scene.choices.push((path.clone(), node.next));
                }
                s.scene.choose()?;
                flags.modal = Some(Modal::Select(selection));
                Ok(Output::NekoChoice(path))
            }
            // CCallFlowChart 45DFA0 literally returns 0. Unlike returns 1/2,
            // 45CD0C..45CDCF yields without moving the flow iterator.
            30 => {
                s.pc = id;
                Ok(Output::Frame)
            }
            // 45E9E8 -> 677200 -> 45E5B0: CFLCControll does NOT make
            // the presence check in CFLCChecker. Preserve the raw string
            // and signed mode for the scene; no file or device I/O here.
            // 414D50 -> 4149F0 consumes +76684 and +28D6C on scene entry.
            40 => {
                let definition = sjis(&self.bytes[node.strings[1].clone()])?;
                flags.modal = Some(Modal::ExternalScene {
                    definition,
                    mode: a[0],
                    frames: 0,
                });
                s.scene.dirty = true;
                Ok(Output::Frame)
            }
            // CFLCChecker 45E520 first probes the USB device (4D06D0).
            // No HID backend is mounted. This path precedes all flag tests.
            41 => {
                s.pc = node.next;
                Ok(Output::Continue)
            }
            _ => unreachable!(),
        }
    }
}

fn player_table(
    fs: &dyn ClientStorage,
    parse: fn(&[u8]) -> Result<Option<Vec<String>>>,
) -> Result<Option<Vec<String>>> {
    let mut found = None;
    for path in fs.list(Mount::Asset, "")? {
        if !path.to_ascii_lowercase().ends_with(".exe") {
            continue;
        }
        let Ok(exe) = read(fs, &path) else { continue };
        let Ok(pe) = crysirror_resource::pe::PeData::parse(&exe) else {
            continue;
        };
        for section in pe
            .sections()
            .iter()
            .filter(|s| s.name.starts_with(b".rdata\0"))
        {
            let data = pe.rva_slice(section.rva, section.file_size as usize)?;
            if let Some(names) = parse(data)? {
                ensure!(found.is_none(), "ambiguous Neko scene resource table");
                found = Some(names);
            }
        }
    }
    Ok(found)
}

impl ContextState {
    // nekopack/masked-bmp is a path-based decoder. It opens the sibling
    // BMP relative to the ALP through the existing resource service.
    pub(crate) fn flow_image(fs: &dyn ClientStorage, path: String) -> Result<String> {
        VfsPath::new(Mount::Asset, &path)?;
        if let Some(stem) = path.strip_suffix(".bmp") {
            let mask = format!("{stem}.alp");
            if fs.exists(&VfsPath::new(Mount::Asset, &mask)?) {
                return Ok(mask);
            }
        }
        Ok(path)
    }

    pub(crate) fn valid_flow(&self, scene: &Scene, canvas: [u32; 2]) -> bool {
        match &self.flags.modal {
            None => true,
            Some(Modal::Select(menu)) => self.flow && menu.valid(scene, canvas),
            Some(Modal::Credits(roll)) => self.flow && roll.valid(),
            Some(Modal::Return { frames, .. }) => self.flow && *frames <= 30,
            Some(Modal::ExternalScene {
                definition, frames, ..
            }) => {
                self.flow
                    && *frames <= 30
                    && definition.len() <= 3 * 65536
                    && !definition.contains('\0')
            }
        }
    }

    pub(super) fn advance_flow(&mut self, scene: &mut Scene, _dt: u32) {
        // Like the shake/sand counters, these are native presentation ticks.
        match &mut self.flags.modal {
            None => return,
            Some(Modal::Select(menu)) => {
                scene.dirty |= menu.tick();
                return;
            }
            Some(Modal::Credits(roll)) => roll.tick(),
            Some(Modal::ExternalScene { frames, .. } | Modal::Return { frames, .. }) => {
                *frames = (*frames + 1).min(30)
            }
        }
        scene.dirty = true;
    }

    pub(crate) fn flow_input(
        &mut self,
        scene: &mut Scene,
        frame: &InputFrame,
        keys: u64,
    ) -> Result<bool> {
        match &mut self.flags.modal {
            None => return Ok(true),
            Some(Modal::Select(menu)) => {
                if !menu.input(scene, frame, keys)? {
                    return Ok(false);
                }
                scene.choices.clear();
                scene.choosing = false;
            }
            Some(Modal::Credits(roll)) => {
                if !roll.input(keys) {
                    return Ok(false);
                }
            }
            Some(Modal::ExternalScene { frames, mode, .. }) => {
                if *frames < 30 {
                    return Ok(false);
                }
                // 45E5EE schedules outer scene 4 with 46667B(1, 30).
                // Never fall through to the next FLOW node at the boundary.
                anyhow::bail!("unsupported Neko external FeeLinC scene 4 (mode {mode})");
            }
            Some(Modal::Return { view, frames }) => {
                if *frames < 30 {
                    return Ok(false);
                }
                // 440fab..44102c writes the pre-replay snapshot. 408196
                // reads it and 40821c..4083ea restores up to ten auxiliary
                // scene states. A raw replay FLOW is missing this caller.
                if *view {
                    anyhow::bail!(
                        "Neko replay return requires the play_view save and scene menu (408000)"
                    );
                }
                anyhow::bail!("Neko title scene 28 assets not bound");
            }
        }
        self.flags.modal = None;
        scene.dirty = true;
        Ok(true)
    }

    pub(crate) fn draw_flow(&self, layers: &mut Layers, canvas: [u32; 2]) {
        match &self.flags.modal {
            None => {}
            Some(Modal::Select(menu)) => menu.draw(layers),
            Some(Modal::Credits(roll)) => roll.draw(layers, canvas),
            Some(Modal::ExternalScene { frames, .. } | Modal::Return { frames, .. }) => {
                blackout(layers, canvas, *frames, 30)
            }
        }
    }
}

fn blackout(layers: &mut Layers, [w, h]: [u32; 2], frame: u32, ticks: u32) {
    let alpha = (u64::from(frame) * 255 / u64::from(ticks.max(1))).min(255);
    layers.insert(
        91010,
        json!({"id":91010,"order":[90010,0],"rect":[0,0,w,h],
        "paint":{"kind":"solid","color":[0,0,0,alpha]}}),
    );
}

fn slot(n: i32) -> Result<u32> {
    ensure!((0..10_000).contains(&n), "invalid Neko flag index {n}");
    Ok(n as u32)
}
impl Macros {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        // Compare the original CP932 bytes. A Unicode collation changes ordinals.
        let mut groups: [BTreeMap<&[u8], u32>; 2] = Default::default();
        let mut section = None;
        for line in bytes.split(|c| *c == b'\n') {
            let mut words = line
                .split(|c| c.is_ascii_whitespace() || *c == 0)
                .filter(|s| !s.is_empty());
            let Some(name) = words.next() else { continue };
            if name.starts_with(b"//") {
                continue;
            }
            if name == b"#p" {
                section = match words.next() {
                    Some(b"Global") => Some(0usize),
                    Some(b"Senario") => Some(1),
                    _ => None,
                };
            } else if name == b"##" {
                section = None
            } else if let Some(i) = section {
                let value = std::str::from_utf8(words.next().context("Neko macro missing slot")?)?
                    .parse::<i32>()?;
                groups[i].insert(name, slot(value)?);
            }
        }
        Ok(Self(groups.map(|map| map.into_values().collect())))
    }
    fn resolve(&self, bank: usize, ordinal: i32) -> Result<u32> {
        self.0
            .get(bank)
            .and_then(|v| v.get(ordinal as usize))
            .copied()
            .with_context(|| format!("undefined Neko flag macro {bank}:{ordinal}"))
    }
    pub(super) fn execute(&self, node: &Node, s: &mut State) -> Result<()> {
        let a = &node.args;
        let flags = &mut s.neko.flags;
        let selected = s.scene.selected as i32;
        // 2017 CResultSelect and CViewResultSelect use +408 on success, +404 otherwise.
        let branch = match node.op {
            4 => selected == a[0],
            5 | 6 => {
                let bank = a[0] as usize;
                ensure!(bank < 2, "invalid Neko flag bank {bank}");
                let index = self.resolve(bank, a[1 + bank])?;
                // Unlike the left operand, the right side is a raw slot or immediate.
                let rhs = match a[4] {
                    0 | 1 => flags.banks[a[4] as usize]
                        .get(&slot(a[5])?)
                        .copied()
                        .unwrap_or_default(),
                    2 => a[5],
                    n => anyhow::bail!("invalid Neko flag operand {n}"),
                };
                let dest = &mut flags.banks[bank];
                let lhs = dest.get(&index).copied().unwrap_or_default();
                if node.op == 6 {
                    let value = match a[3] {
                        0 => rhs,
                        1 => lhs.wrapping_add(1),
                        2 => lhs.wrapping_sub(1),
                        3 => lhs.wrapping_add(rhs),
                        4 => lhs.wrapping_sub(rhs),
                        n => anyhow::bail!("invalid Neko flag operation {n}"),
                    };
                    dest.insert(index, value);
                    return Ok(());
                }
                match a[3] {
                    0 => lhs == rhs,
                    1 => lhs != rhs,
                    2 => lhs <= rhs,
                    3 => lhs >= rhs,
                    4 => lhs < rhs,
                    5 => lhs > rhs,
                    n => anyhow::bail!("invalid Neko flag comparison {n}"),
                }
            }
            7 => {
                let index = self.resolve(0, a[0])?;
                ensure!((0..=1).contains(&a[1]), "invalid Neko view flag");
                *flags.banks[0].entry(index).or_default() |= 1 << a[1];
                return Ok(());
            }
            8 => {
                flags.scenario_status = Some(self.resolve(1, a[0])?);
                return Ok(());
            }
            21 => {
                let index = self.resolve(0, a[0])?;
                match flags.banks[0].get(&index).copied().unwrap_or_default() & 3 {
                    1 => true,
                    2 => false,
                    _ => selected == a[1],
                }
            }
            _ => unreachable!(),
        };
        s.pc = if branch { node.alternate } else { node.next };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(s: &mut State, op: u32, args: &[i32]) -> Result<Output> {
        let mut record = crate::tests::node(1, 10, op, b"");
        record[148..152].copy_from_slice(&11u32.to_le_bytes());
        for (a, bytes) in args.iter().zip(record[16..144].chunks_exact_mut(4)) {
            bytes.copy_from_slice(&a.to_le_bytes());
        }
        let mut script = Script::new([NEKO_HEADER, &1u32.to_le_bytes(), &record].concat())?;
        script.macros = Macros::parse(
            b"// test\r\n#p Global\r\nZ 14\nA\t1000 // first\n##\n#p Senario\nB 4001\nA 4000\n##\n",
        )?;
        s.pc = 1;
        s.neko.flow = true;
        script.step(s)
    }
    fn execute(s: &mut State, op: u32, args: &[i32]) -> Result<u32> {
        run(s, op, args)?;
        Ok(s.pc)
    }

    #[test]
    fn ordinal_destination_raw_source_signed_comparisons_and_save() {
        let mut s = State::default();
        // Id 117 on the 2017 prologue flow.
        assert_eq!(execute(&mut s, 6, &[0, 0, 0, 0, 2, 1]).unwrap(), 10);
        assert_eq!(s.neko.flags.banks[0][&1000], 1);
        execute(&mut s, 6, &[1, -1, 1, 0, 0, 1000]).unwrap();
        execute(&mut s, 6, &[1, -1, 1, 4, 2, 4]).unwrap();
        execute(&mut s, 6, &[0, 1, 0, 3, 1, 4001]).unwrap();
        execute(&mut s, 8, &[1]).unwrap();
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko).unwrap()).unwrap();
        assert_eq!(s.neko.flags.scenario_status, Some(4001));
        assert_eq!(s.neko.flags.banks[0][&14], -3);
        for (rhs, truth) in [
            (-3, [true, false, true, true, false, false]),
            (0, [false, true, true, false, true, false]),
            (-4, [false, true, false, true, false, true]),
        ] {
            for (cmp, value) in truth.into_iter().enumerate() {
                assert_eq!(
                    execute(&mut s, 5, &[0, 1, 0, cmp as i32, 2, rhs]).unwrap(),
                    if value { 11 } else { 10 }
                );
            }
        }
        assert_eq!(execute(&mut s, 5, &[1, 0, 1, 0, 0, 14]).unwrap(), 11);
        execute(&mut s, 6, &[0, 1, 0, 0, 2, i32::MAX]).unwrap();
        for (op, expected) in [(1, i32::MIN), (2, i32::MAX)] {
            execute(&mut s, 6, &[0, 1, 0, op, 2, 55]).unwrap();
            assert_eq!(s.neko.flags.banks[0][&14], expected);
        }
        for args in [
            [0, 2, 0, 0, 2, 1],
            [1, 0, -1, 1, 2, 1],
            [1, 0, 1, 0, 1, 10_000],
            [2, 1, 1, 0, 1, 0],
        ] {
            assert!(execute(&mut s, 6, &args).is_err());
        }
        assert_eq!(s.neko.flags.banks[1][&4001], -3);
    }
    #[test]
    fn result_edges_honor_both_history_bits_and_current_selection() {
        let mut s = State::default();
        s.scene.selected = 1;
        assert_eq!(execute(&mut s, 4, &[0]).unwrap(), 10);
        assert_eq!(execute(&mut s, 4, &[1]).unwrap(), 11);
        for (flags, expected) in [(0, [10, 11]), (1, [11, 11]), (2, [10, 10]), (3, [10, 11])] {
            execute(&mut s, 6, &[0, 0, 0, 0, 2, 32]).unwrap();
            for bit in 0..2 {
                if flags & (1 << bit) != 0 {
                    execute(&mut s, 7, &[0, bit]).unwrap();
                }
            }
            assert_eq!(s.neko.flags.banks[0][&1000], 32 | flags);
            assert_eq!(
                [0, 1].map(|i| execute(&mut s, 21, &[0, i]).unwrap()),
                expected
            );
        }
    }

    const CANVAS: [u32; 2] = [1280, 720];

    fn frame(s: &mut State, x: i32, y: i32, keys: u64) -> Result<bool> {
        let f = InputFrame {
            pointer_x: x,
            pointer_y: y,
            ..Default::default()
        };
        s.neko.advance(&mut s.scene, 16);
        s.neko.flow_input(&mut s.scene, &f, keys)
    }

    fn layers(s: &State) -> Layers {
        let mut out = s.scene.layers(CANVAS);
        s.neko.draw_flow(&mut out, CANVAS);
        out
    }

    #[test]
    fn atlas_hover_click_outside_save_during_commit_and_branch() -> Result<()> {
        let mut s = State::default();
        assert!(matches!(run(&mut s,3,&[1,2,0,0,1,0])?, Output::NekoChoice(name) if name=="N"));
        assert!(s.scene.choosing && s.scene.blocked());
        assert!(!s.neko.valid_flow(&s.scene, CANVAS));
        assert!(
            s.neko
                .bind_choice("obj/q.bmp".into(), [1437, 600], CANVAS)
                .is_err()
        );
        s.neko
            .bind_choice("obj/q.bmp".into(), [1436, 600], CANVAS)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        assert!(!s.neko.valid_flow(&s.scene, [640, 360]));
        let out = layers(&s);
        assert!(!out.contains_key(&1600));
        assert_eq!(out[&91000]["rect"], json!([281, 160, 718, 120]));
        assert_eq!(out[&91001]["rect"], json!([281, 312, 718, 120]));
        assert_eq!(out[&91001]["paint"]["asset"], "obj/q.bmp");
        assert_eq!(out[&91001]["uv"], json!([0.5, 0., 1., 0.2_f32]));
        for (x, y) in [(281, 280), (999, 312), (281, 432), (280, 160)] {
            assert!(!frame(&mut s, x, y, buttons::MOUSE_LEFT)?);
        }
        assert!(!frame(&mut s, 281, 312, 0)?);
        assert_eq!(layers(&s)[&91001]["uv"], json!([0.5, 0.2_f32, 1., 0.4_f32]));
        for _ in 0..8 {
            assert!(!frame(&mut s, 281, 312, 0)?);
        }
        let out = layers(&s);
        assert!(out[&91001]["rect"][2].as_i64().unwrap() > 718);
        assert!(out[&91000]["rect"][2].as_i64().unwrap() < 718);
        assert!(!frame(&mut s, 998, 431, buttons::MOUSE_LEFT)?);
        assert_eq!(layers(&s)[&91001]["uv"], json!([0.5, 0.4_f32, 1., 0.6_f32]));
        s = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..82 {
            assert!(!frame(&mut s, 281, 160, buttons::MOUSE_LEFT)?);
        }
        assert!(frame(&mut s, 281, 160, 0)?);
        assert!(!s.scene.blocked() && !layers(&s).contains_key(&91001));
        assert_eq!((s.pc, s.scene.selected), (10, 1));
        assert_eq!(execute(&mut s, 4, &[1])?, 11);
        assert_eq!(execute(&mut s, 4, &[0])?, 10);
        Ok(())
    }

    #[test]
    fn play_view_history_selects_the_result_even_when_click_disagrees() -> Result<()> {
        for (bits, expected) in [(0, 10), (1, 11), (2, 10), (3, 10)] {
            let mut s = State::default();
            run(&mut s, 6, &[0, 0, 0, 0, 2, bits])?;
            assert!(matches!(run(&mut s, 20, &[0])?, Output::NekoChoice(_)));
            s.neko
                .bind_choice("obj/view.bmp".into(), [1436, 600], CANVAS)?;
            assert!(!frame(&mut s, 0, 0, buttons::DOWN)?);
            assert_eq!(s.scene.selected, 1);
            assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
            for _ in 0..83 {
                frame(&mut s, 0, 0, 0)?;
            }
            assert_eq!(execute(&mut s, 21, &[0, 0])?, expected);
        }
        let mut s = State::default();
        assert!(run(&mut s, 20, &[2]).is_err());
        assert!(run(&mut s, 3, &[4, 2]).is_err());
        assert!(!s.scene.choosing);
        Ok(())
    }

    #[test]
    fn no_advance_call_device_absent_and_missing_device_scene() -> Result<()> {
        let mut s = State::default();
        assert!(matches!(run(&mut s, 30, &[])?, Output::Frame));
        assert_eq!(s.pc, 1);
        assert!(s.neko.stack.is_empty());
        assert_eq!(execute(&mut s, 41, &[])?, 10);
        assert!(matches!(run(&mut s, 40, &[-3, 700])?, Output::Frame));
        assert_eq!(s.pc, 10);
        for _ in 0..15 {
            assert!(!frame(&mut s, 0, 0, buttons::ENTER)?);
        }
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
        s.neko = serde_json::from_slice(&serde_json::to_vec(&s.neko)?)?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        assert!(
            matches!(&s.neko.flags.modal,Some(Modal::ExternalScene{definition,mode:-3,frames:15}) if definition=="N")
        );
        for _ in 15..29 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        let error = frame(&mut s, 0, 0, 0).unwrap_err().to_string();
        assert!(error.contains("scene 4") && error.contains("mode -3"));
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 255]));
        assert_eq!(s.pc, 10);
        assert!(!s.halted);
        assert!(s.neko.channels.is_empty());
        Ok(())
    }

    fn start_roll() -> Result<State> {
        let mut s = State::default();
        assert!(matches!(run(&mut s, 2, &[1, 500])?, Output::NekoCredits));
        let files = (0..20).map(|i| format!("obj/{i}.bmp")).collect();
        s.neko.bind_credits(files, [[449, 174], [576, 4140]])?;
        Ok(s)
    }

    #[test]
    fn staff_roll_layers_timers_manual_exit_and_save() -> Result<()> {
        let mut s = start_roll()?;
        assert!(s.neko.valid_flow(&s.scene, CANVAS));
        for _ in 0..15 {
            assert!(!frame(&mut s, 0, 0, buttons::MOUSE_LEFT)?);
        }
        assert_eq!(layers(&s)[&91010]["paint"]["color"], json!([0, 0, 0, 127]));
        for _ in 15..180 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91013]["rect"], json!([681, 273, 449, 174]));
        assert_eq!(layers(&s)[&91013]["paint"]["tint"][3], 127);
        for _ in 180..450 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91014]["rect"], json!([452, 660, 576, 4140]));
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/4.bmp");
        for _ in 0..630 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["tint"][3], 128);
        assert!(layers(&s)[&91014]["rect"][1].as_i64().unwrap() < 480);
        for _ in 630..720 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/5.bmp");
        assert!(!frame(&mut s, 0, 0, buttons::MOUSE_RIGHT)?);
        for _ in 0..60 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        s = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        assert_eq!(layers(&s)[&91015]["paint"]["tint"][3], 127);
        for _ in 60..119 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert!(frame(&mut s, 0, 0, 0)?);
        assert_eq!(s.pc, 10);
        assert!(layers(&s).is_empty());
        Ok(())
    }

    #[test]
    fn staff_roll_ends_after_both_credits_and_final_slide() -> Result<()> {
        let mut s = start_roll()?;
        for _ in 0..11700 {
            assert!(!frame(&mut s, 0, 0, 0)?);
        }
        assert_eq!(layers(&s)[&91011]["paint"]["asset"], "obj/19.bmp");
        for _ in 11700..12400 {
            if frame(&mut s, 0, 0, 0)? {
                assert_eq!(s.pc, 10);
                return Ok(());
            }
        }
        anyhow::bail!("staff roll failed to return to the chart")
    }
    #[test]
    #[ignore = "requires a local unmodified 2017 FLOW chart"]
    fn original_choice_nodes_continue_through_both_result_edges() -> Result<()> {
        let bytes = std::fs::read(std::env::var("NEKO_FLOW_2017")?)?;
        let chart = Script::new(bytes)?;
        let mut choices = 0;
        for (&id, node) in chart.nodes.iter().filter(|(_, n)| n.op == 3) {
            let result = &chart.nodes[&node.next];
            assert_eq!(result.op, 4);
            for (y, index) in [(180, 0), (330, 1)] {
                let mut s = State {
                    pc: id,
                    ..Default::default()
                };
                s.neko.flow = true;
                let Output::NekoChoice(name) = chart.step(&mut s)? else {
                    anyhow::bail!("expected selection at {id}");
                };
                assert!(name.ends_with(".bmp"));
                s.neko.bind_choice(name, [1436, 600], CANVAS)?;
                assert!(!frame(&mut s, 450, y, buttons::MOUSE_LEFT)?);
                for _ in 0..83 {
                    frame(&mut s, 450, y, 0)?;
                }
                assert!(!s.scene.choosing);
                chart.step(&mut s)?;
                assert_eq!(
                    s.pc,
                    if result.args[0] == index {
                        result.alternate
                    } else {
                        result.next
                    }
                );
                assert!(chart.nodes.contains_key(&s.pc));
            }
            choices += 1;
        }
        assert_eq!(choices, 11);
        Ok(())
    }
}
