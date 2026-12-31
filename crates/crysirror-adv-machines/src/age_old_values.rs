// SPDX-License-Identifier: MPL-2.0
//! AGE 2.90: addresses stay symbolic. In particular 0x65 captures the
//! *slot*, even when it is unset, not the cell it happens to point at.
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Values {
    globals: BTreeMap<u32, GlobalRef>,
    // An invocation can recur at the same depth. Preloaded frames can
    // also resume at a different depth, with their original storage.
    #[serde(default)]
    pub(super) active_owner: u64,
    #[serde(default)]
    last_owner: u64,
    pub(super) matte: Option<[u8; 3]>,
}

#[derive(Serialize, Deserialize)]
struct GlobalRef {
    cell: (u32, u32),
    #[serde(default)]
    owner: u64,
    // Older CrySirror snapshots identified a frame by module and depth.
    frame: Option<(u32, usize)>,
}

pub(super) fn ref_key(script: &Script, a: Arg) -> Result<u32> {
    if matches!(a.0, 6 | 8) {
        ensure!(a.1 < 262_144, "invalid global reference index");
        Ok((a.0 - 6) * 262_144 + a.1)
    } else {
        script.pointer(a)
    }
}

pub(super) fn bind_ref(script: &Script, s: &mut State, ptr: Arg, target: Arg) -> Result<()> {
    let key = ref_key(script, ptr)?;
    let cell = (target.0, target.1);
    if matches!(ptr.0, 6 | 8) {
        let values = &mut s.age.old_values;
        let owner = if target.0 >= 9 {
            if values.active_owner == 0 {
                values.last_owner = values
                    .last_owner
                    .checked_add(1)
                    .context("AGE frame ID limit")?;
                values.active_owner = values.last_owner;
            }
            values.active_owner
        } else {
            0
        };
        values.globals.insert(
            key,
            GlobalRef {
                cell,
                owner,
                frame: None,
            },
        );
    } else {
        s.age.refs.insert(key, cell);
    }
    Ok(())
}

pub(super) fn resolve_ref(script: &Script, s: &State, ptr: Arg) -> Result<Arg> {
    let key = ref_key(script, ptr)?;
    let &(kind, index) = if matches!(ptr.0, 6 | 8) {
        let r = s
            .age
            .old_values
            .globals
            .get(&key)
            .context("unset global reference")?;
        // Avoid silently redirecting an address into a callee's locals.
        ensure!(
            (r.owner == 0 || r.owner == s.age.old_values.active_owner)
                && r.frame.is_none_or(|f| f == (s.module, s.frames.len())),
            "unsupported AGE reference to another script frame"
        );
        &r.cell
    } else {
        s.age.refs.get(&key).context("unset local reference")?
    };
    // A second implicit lookup would turn &p into p and even loop on &self.
    Ok(Arg(kind, index))
}

// Compare addresses without reading through them. A caller's local index
// was checked at bind time against the *caller* module's bank lengths.
pub(super) fn address(script: &Script, s: &State, operand: Arg) -> Result<((u32, u64), u32)> {
    let values = &s.age.old_values;
    if matches!(operand.0, 6 | 8)
        && let Some(r) = values.globals.get(&ref_key(script, operand)?)
        && r.owner != 0
        && r.owner != values.active_owner
    {
        ensure!(
            s.frames
                .iter()
                .chain(s.age.slots.values())
                .any(|f| f.ref_owner == r.owner),
            "expired AGE frame reference"
        );
        return Ok(((r.cell.0, r.owner), r.cell.1));
    }
    let target = if matches!(operand.0, 6 | 8 | 12..=14) {
        resolve_ref(script, s, operand)?
    } else {
        operand
    };
    let (kind, _) = script.cell(target)?;
    let owner = if kind >= 9 { values.active_owner } else { 0 };
    Ok(((kind, owner), target.1))
}

impl Script {
    pub(super) fn old_value_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        match op {
            0x65 => {
                // 4115f0 -> 411630 (LEA into the global / frame bank),
                // then 411430 (store through jump table 411524).
                ensure!(matches!(a[1].0, 6 | 12), "invalid AGE address-of source");
                ensure!(
                    matches!(a[0].0, 6 | 8 | 12 | 14),
                    "invalid AGE address-of destination"
                );
                ref_key(self, a[1])?;
                bind_ref(self, s, a[0], a[1])?;
            }
            0x81 => {
                // 413630: the Win32 COLORREF at +50640 is the third
                // colour sent to 437390. Keep RGB like 0x76 and 0x77.
                let [_, r, g, b] = self.num(s, a[0])?.to_be_bytes();
                s.age.old_values.matte = Some([r, g, b]);
            }
            _ => bail!("invalid AGE value opcode {op:#x}"),
        }
        Ok(Output::Continue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn script(code: &[u32]) -> Script {
        let n = code.len() as u32;
        let mut bytes = b"SYS3290 ".to_vec();
        for v in [8, 0, 2, 4, 0, 2, 28, 0, n, 0, n, 0, n]
            .into_iter()
            .chain(code.iter().copied())
        {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Script::new(bytes).unwrap()
    }

    #[test]
    fn slot_identity_survives_binding_rebinding_and_snapshot() {
        let p = script(&[
            0x65, 12, 0, 12, 1, 0x65, 8, 2, 12, 1, 0x63, 12, 1, 3, 7, 0x66, 3, 4, 12, 0, 8, 2,
            0x67, 3, 5, 12, 0, 12, 1, 0x63, 12, 1, 3, 8, 0x66, 3, 6, 12, 0, 8, 2,
        ]);
        let mut s = State::default();
        for _ in 0..3 {
            p.step(&mut s).unwrap();
        }
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s).unwrap()).unwrap();
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        for k in 4..=6 {
            assert_eq!(s.ints.get(&k), Some(&1));
        }
        assert!(matches!(resolve_ref(&p, &s, Arg(8, 2)), Ok(Arg(12, 1))));
        assert!(matches!(resolve_ref(&p, &s, Arg(12, 1)), Ok(Arg(3, 8))));
    }

    #[test]
    fn global_pointer_banks_bind_without_prior_values_and_keep_frame_identity() {
        let p = script(&[
            0x63, 6, 0, 3, 2, 0x63, 8, 0, 5, 1, 0x55, 6, 0, 0, 73, 0x65, 8, 1, 12, 2,
        ]);
        let mut s = State::default();
        for _ in 0..4 {
            p.step(&mut s).unwrap();
        }
        assert_eq!(s.ints.get(&2), Some(&73));
        let caller = Frame::take(&mut s);
        s.frames.push(caller);
        assert!(matches!(resolve_ref(&p, &s, Arg(8, 0)), Ok(Arg(5, 1))));
        assert!(resolve_ref(&p, &s, Arg(8, 1)).is_err());
        s.frames.pop().unwrap().restore(&mut s);
        assert!(matches!(resolve_ref(&p, &s, Arg(8, 1)), Ok(Arg(12, 2))));
    }

    #[test]
    fn same_module_calls_compare_slot_identity_across_snapshot_and_reentry() -> Result<()> {
        let caller = script(&[
            0x65, 6, 0, 12, 1, // both point to the same unset pointer slot
            0x65, 6, 1, 12, 1, 3, 0, 0, // recursive call
            0x66, 3, 2, 6, 0, 6, 1, 3, 0, 0,
        ]);
        let child = script(&[
            0x65, 6, 2, 12, 1, 0x66, 3, 0, 6, 0, 6, 1, 0x67, 3, 1, 6, 0, 6, 2, 2,
        ]);
        let mut s = State::default();
        caller.step(&mut s)?;
        caller.step(&mut s)?;
        assert!(matches!(caller.step(&mut s)?, Output::Switch));
        child.step(&mut s)?;
        let mut s: State = serde_json::from_slice(&serde_json::to_vec(&s)?)?;
        child.step(&mut s)?;
        child.step(&mut s)?;
        assert_eq!((s.ints[&0], s.ints[&1]), (1, 1));
        assert!(matches!(child.step(&mut s)?, Output::Switch));
        caller.step(&mut s)?;
        assert_eq!(s.ints[&2], 1);
        assert!(matches!(caller.step(&mut s)?, Output::Switch));
        // The earlier child's slot has expired even though module, depth
        // and index are identical. Allocating a new slot cannot revive it.
        script(&[0x65, 6, 3, 12, 1]).step(&mut s)?;
        let stale = script(&[0x66, 3, 3, 6, 2, 6, 3]);
        s.pc = 0;
        assert!(
            stale
                .step(&mut s)
                .err()
                .unwrap()
                .to_string()
                .contains("expired")
        );
        assert!(!s.ints.contains_key(&3));
        Ok(())
    }

    #[test]
    fn parked_script_retains_its_slots_until_unloaded() -> Result<()> {
        let mut s = State::default();
        s.age.register_script(4, 20);
        let caller = script(&[8, 0, 4, 0x66, 3, 0, 6, 1, 6, 1, 7, 0, 4]);
        let callee = script(&[0x65, 6, 1, 12, 2, 2]);
        assert!(matches!(caller.step(&mut s)?, Output::Switch));
        callee.step(&mut s)?;
        assert!(matches!(callee.step(&mut s)?, Output::Switch));
        caller.step(&mut s)?;
        assert_eq!(s.ints[&0], 1);
        assert!(matches!(caller.step(&mut s)?, Output::Unload(4)));
        assert!(address(&caller, &s, Arg(6, 1)).is_err());
        Ok(())
    }

    #[test]
    fn address_of_global_slot_needs_no_value_and_rejects_bad_sources_atomically() {
        let p = script(&[
            0x65, 14, 0, 6, 2, 0x65, 14, 0, 14, 0, 0x65, 14, 0, 12, 4, 0x65, 6, 2, 6, 2,
        ]);
        let mut s = State::default();
        p.step(&mut s).unwrap();
        assert!(p.step(&mut s).is_err());
        assert!(p.step(&mut s).is_err());
        assert!(matches!(resolve_ref(&p, &s, Arg(14, 0)), Ok(Arg(6, 2))));
        p.step(&mut s).unwrap();
        assert!(matches!(resolve_ref(&p, &s, Arg(6, 2)), Ok(Arg(6, 2))));
    }
}
