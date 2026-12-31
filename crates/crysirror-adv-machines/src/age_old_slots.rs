// SPDX-License-Identifier: MPL-2.0
//! AGE 2.90 (戦女神2 manual update 1.03). Menu availability is
//! independent of scripted save/load and host checkpoints.
use super::*;

impl Script {
    pub(super) fn old_slot_op(&self, s: &mut State, op: u32, a: [Arg; 11]) -> Result<Output> {
        match op {
            // 415fb0 / 415ff0: both read operand 1 through 40d0a0.
            // +9b988 and +9b98c start at 1 (4040bb), not 0.
            0xb0 | 0xb1 => {
                let value = self.num(s, a[0])?;
                let gates = s.age.saves.slot_menu.get_or_insert([1, 1]);
                gates[(op - 0xb0) as usize] = value;
                Ok(Output::Continue)
            }
            // 4160c0: 435c30 resolves a numeric member ordinal. The
            // two 1s passed to 407cd0 select restore with scene/history.
            // Unlike 415a40 (ab), only CreateFile failure writes operand 1.
            0x190 => {
                let status = self.key(a[0], false)?;
                let file = self.num(s, a[1])?;
                Ok(Output::AgeSave(save::Request::Disk(
                    save::Job::named_resume(status, file),
                )))
            }
            _ => bail!("unknown AGE slot operation {op:#x}"),
        }
    }
}

impl save::Session {
    pub(super) fn disabled_slots(&self, scene: &crate::scene::Scene, disabled: &mut Vec<u32>) {
        let Some([save, load]) = self.slot_menu else {
            return;
        };
        // 443926 and 449e58 refresh both Win32 menus. Resource MENU 110:
        // 9c43 Save, 9c44 Load. +9b978 mask 90000000 represents waiting
        // (41934d, fa) and choice input (414f40, 8e / 415790, 95).
        if save == 0 || !(scene.waiting || scene.choosing) {
            disabled.push(0x9c43);
        }
        if load == 0 {
            disabled.push(0x9c44);
        }
    }
}
