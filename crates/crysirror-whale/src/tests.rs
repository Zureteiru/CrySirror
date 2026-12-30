// SPDX-License-Identifier: MPL-2.0
use super::*;
use crysirror_core::service::buttons;
use script::Script;
fn lines(src: &str) -> Result<Script> {
    Script::parse(&encoding_rs::SHIFT_JIS.encode(src).0)
}
#[test]
fn cp932_dialogue_and_breaks() -> Result<()> {
    let script = lines("*top\r\n【表,vo01,2】「空[n]と雪」\r\n　終わり\r\n")?;
    assert_eq!(script.target("*top")?, 0);
    let Op::Message(m) = &script.lines[0].op else {
        panic!()
    };
    assert_eq!(m.speaker, "表");
    assert_eq!(m.tags, ["vo01", "2"]);
    assert_eq!(m.text, "「空\nと雪」");
    let Op::Message(m) = &script.lines[1].op else {
        panic!()
    };
    assert!(m.text.starts_with('　'));
    Ok(())
}
#[test]
fn message_commands_and_bom() -> Result<()> {
    let s = Script::parse("\u{feff}CS 1,\"【雪】「白い」\"\nMS.HS \"（雨）\",2".as_bytes())?;
    for l in s.lines {
        assert!(matches!(l.op, Op::Message(_)))
    }
    Ok(())
}
#[test]
fn choice_handles_keyboard_and_pointer() -> Result<()> {
    let s = lines("SELECT \"雪,*snow\", \"雨,*rain\"\n*snow\n　雪\n*rain\n　雨")?;
    let Op::Select(items) = &s.lines[0].op else {
        panic!()
    };
    let mut layout = Layout {
        width: 1280,
        height: 720,
        ..Default::default()
    };
    let mut ops = vec![];
    layout.choices(items, 0, &mut ops);
    assert_eq!(ops.len(), 4);
    let mut focus = 0;
    let key = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    assert_eq!(layout.choose(2, &mut focus, key(buttons::UP)), None);
    let i = layout.choose(2, &mut focus, key(buttons::ENTER)).unwrap();
    assert_eq!(s.target(&items[i].label)?, 2);
    let click = |x, y| InputFrame {
        pointer_x: x,
        pointer_y: y,
        ..key(buttons::MOUSE_LEFT)
    };
    assert_eq!(layout.choose(2, &mut focus, click(0, 0)), None);
    assert_eq!(layout.choose(2, &mut focus, click(640, 330)), Some(0));
    layout.message(
        &script::Message {
            speaker: String::new(),
            tags: vec![],
            text: "a".into(),
        },
        &mut ops,
    );
    assert_eq!(ops[4]["op"], "remove");
    assert_eq!(layout.visible, 2);
    Ok(())
}
#[test]
fn bounded_nested_calls_and_parameters() -> Result<()> {
    let s = lines(
        "defsub show\nshow 23,hello\ngoto *done\n*show\ngetParam %n,$s\ngosub *inner,$s\nreturn\n*inner\ngetParam $p\nupper $q,$p\nreturn\n*done\nend",
    )?;
    let mut f = Flow::default();
    for _ in 0..9 {
        let Op::Command(cmd, a) = &s.lines[f.pc].op else {
            panic!()
        };
        f.pc += 1;
        assert!(f.execute(&s, cmd, a)?);
    }
    assert_eq!(f.depth(), 0);
    assert_eq!(f.pc, s.target("*done")?);
    assert_eq!(f.resolve(&["%n".into(), "$q".into()])?, ["23", "HELLO"]);
    assert!(f.execute(&s, "return", &[]).is_err());
    Ok(())
}
#[test]
fn malformed_and_unrelated_inputs() {
    for src in [
        "*top\n*top\nend",
        "SELECT \"a,b\"",
        "CS \"broken",
        "SELECT \"bad,*target\"",
        "*generic\ngoto *generic",
    ] {
        assert!(!recognizes(src.as_bytes()).unwrap_or(false));
    }
    assert!(Script::parse(&[0x83]).is_err());
    assert!(Script::parse(b"test\x00").is_err());
}
#[test]
fn unknown_operations_are_not_skipped() -> Result<()> {
    let s = lines("*start\nunknown 1\nend")?;
    let mut f = Flow::default();
    assert!(!f.execute(&s, "unknown", &["1".into()])?);
    assert!(f.execute(&s, "goto", &["*absent".into()]).is_err());
    for _ in 0..128 {
        f.execute(&s, "gosub", &["*start".into()])?;
    }
    assert!(f.execute(&s, "gosub", &["*start".into()]).is_err());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn runtime(src: &str) -> Result<(tempfile::TempDir, crysirror_runtime::Runtime)> {
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("script"))?;
    std::fs::write(
        root.path().join("script/0.txt"),
        encoding_rs::SHIFT_JIS.encode(src).0,
    )?;
    let mut registry = AdapterRegistry::default();
    register(&mut registry)?;
    let project = serde_json::from_value(
        json!({"schema":2,"name":"test","content_revision":"1","assets":"game","canvas":[1280,720],
    "clients":[{"name":"game","adapter":"whale","game":"test","config":{"entry":"script/0.txt","canvas":[1280,720]}}]}),
    )?;
    let mut rt = crysirror_runtime::Runtime::with_asset_root(
        project,
        root.path(),
        &root.path().join("saves"),
        registry,
    )?;
    let started = std::time::Instant::now();
    while rt.poll_vm_preparations()? {
        ensure!(
            started.elapsed().as_secs() < 10,
            "script preparation timeout"
        );
        std::thread::yield_now();
    }
    Ok((root, rt))
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn actual_vm_yields_and_runs_only_chosen_arm() -> Result<()> {
    let (_root, mut rt) = runtime(
        "【雪】「空」\nSELECT \"白,*white\",\"青,*blue\"\n*white\nbadCommand\n*blue\nsleep 50\n　青空\nend",
    )?;
    let key = |buttons_pressed| InputFrame {
        buttons_pressed,
        ..Default::default()
    };
    let status = |rt: &crysirror_runtime::Runtime| rt.inspect()["sessions"][0]["native"].clone();
    assert_eq!(status(&rt)["steps"], 0);
    rt.tick_control(16, key(buttons::ENTER))?;
    assert_eq!(status(&rt)["messages"], 1);
    rt.tick_control(16, key(buttons::ENTER))?;
    rt.tick_control(16, key(buttons::DOWN))?;
    rt.tick_control(16, key(buttons::ENTER))?;
    assert_eq!(status(&rt)["choices"], 1);
    rt.tick_control(30, key(0))?;
    assert_eq!(status(&rt)["messages"], 1);
    rt.tick_control(21, key(0))?;
    assert_eq!(status(&rt)["messages"], 2);
    rt.tick_control(16, key(buttons::ENTER))?;
    assert!(rt.vm_sessions_halted());
    Ok(())
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn unsupported_command_reports_source_line() -> Result<()> {
    let (_root, mut rt) = runtime("*label\n; comment\nbadCommand")?;
    let e = rt.tick_control(16, Default::default()).unwrap_err();
    let msg = format!("{e:#}");
    assert!(
        msg.contains("line 3") && msg.contains("badcommand"),
        "{msg}"
    );
    Ok(())
}

#[test]
fn integer_expression_budget_and_short_circuit() -> Result<()> {
    let mut f = Flow::default();
    f.assign("%a", "5".into())?;
    assert_eq!(f.eval("(%a+1)*3%5 + (0x20 >> 3)")?, 7);
    assert_eq!(f.eval("2147483647+1")?, i32::MIN);
    assert_eq!(f.eval("1 || %missing / 0")?, 1);
    assert_eq!(f.eval("0 && 1/0")?, 0);
    for expr in ["1/0", "(1+2", "7 junk", "%absent", "0x", "1||("] {
        assert!(f.eval(expr).is_err(), "{expr}")
    }
    assert!(f.eval(&format!("{}1", "!".repeat(200))).is_err());
    Ok(())
}

#[test]
fn structured_branches_loops_and_strings() -> Result<()> {
    let s = lines(
        "newScriptInteger %sum,0
for %i,5,1,-1
if %i==4 {
continue
} elseif %i==1 {
break
} else {
for %j,1,2
cal %sum,%sum+%i
next
}
next
mid $v,表雨,2,2
if $v == 雨
cal %sum,%sum+1
else
bad
endif
end",
    )?;
    let mut f = Flow::default();
    for _ in 0..100 {
        let Op::Command(cmd, a) = &s.lines[f.pc].op else {
            panic!()
        };
        if cmd == "end" {
            break;
        }
        f.pc += 1;
        assert!(f.execute(&s, cmd, a)?, "{cmd}");
    }
    assert_eq!(f.value("%sum")?, "21");
    assert_eq!(f.value("$v")?, "雨");
    for bad in [
        "if 1\nend",
        "for %i,0,1\nendif",
        "else",
        "next",
        "if 0\nelse\nelse\nendif",
    ] {
        assert!(lines(bad).is_err(), "{bad}")
    }
    Ok(())
}

#[test]
fn guest_globals_are_session_local_and_budgeted() -> Result<()> {
    let mut vm = bridge::Bridge::default();
    vm.run(true, "function twice(a) return a * 2 end")?;
    vm.run(false, "function plus(a,b) { return a+b; }")?;
    assert_eq!(vm.invoke(true, "twice", &["7".into()])?, "14");
    assert_eq!(vm.invoke(false, "plus", &["2".into(), "8".into()])?, "10");
    assert!(vm.invoke(false, "twice", &[]).is_err());
    assert!(vm.run(true, "while true do end").is_err());
    assert!(vm.run(false, "while(true) {}").is_err());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn ready(rt: &mut crysirror_runtime::Runtime) -> Result<()> {
    let start = std::time::Instant::now();
    while rt.poll_vm_preparations()? {
        ensure!(start.elapsed().as_secs() < 10, "Whale preparation timeout");
        std::thread::yield_now();
    }
    Ok(())
}
#[cfg(not(target_arch = "wasm32"))]
fn step(rt: &mut crysirror_runtime::Runtime, pressed: u64) -> Result<Value> {
    ready(rt)?;
    rt.tick_control(
        16,
        InputFrame {
            buttons_pressed: pressed,
            ..Default::default()
        },
    )?;
    Ok(rt.inspect()["sessions"][0]["native"].clone())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn hooks_and_restore_preserve_call_frames_and_focus() -> Result<()> {
    let (_root, mut rt) = runtime(
        "newScriptInteger %i,0
preMessGosub *before
sufMessGosub *after
gosub *say
if %i!=11
bad
endif
SELECT \"白,*bad\",\"青,*good\"
*bad
bad
*good
end
*say
　空
return
*before
cal %i,%i+1
return
*after
cal %i,%i+10
return",
    )?;
    let page = step(&mut rt, 0)?;
    assert_eq!(page["depth"], 1);
    let bytes = rt.snapshot()?;
    step(&mut rt, buttons::ENTER)?;
    rt.restore(&bytes)?;
    assert_eq!(step(&mut rt, 0)?["messages"], 1);
    step(&mut rt, buttons::ENTER)?;
    step(&mut rt, buttons::DOWN)?;
    let select = rt.snapshot()?;
    step(&mut rt, buttons::UP)?;
    rt.restore(&select)?;
    assert_eq!(step(&mut rt, buttons::ENTER)?["choices"], 1);
    assert!(rt.vm_sessions_halted());
    Ok(())
}

#[test]
#[cfg(not(target_arch = "wasm32"))]
fn jump_uses_physical_lines_and_keeps_variables() -> Result<()> {
    let (root, mut rt) = runtime("newScriptInteger %v,7\nfileJump 1.txt,4\nbad")?;
    std::fs::write(
        root.path().join("script/1.txt"),
        "bad\n; skip\nbad\nif %v!=7\nbad\nendif\nend",
    )?;
    step(&mut rt, 0)?;
    assert_eq!(step(&mut rt, 0)?["entry"], "script/1.txt");
    assert!(rt.vm_sessions_halted());
    Ok(())
}
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn button_focus_cancel_and_mouse() -> Result<()> {
    for (press, result) in [
        (buttons::DOWN, 12),
        (buttons::ESCAPE, -1),
        (buttons::MOUSE_LEFT, 11),
    ] {
        let (_root, mut rt) = runtime(&format!(
            "setBtnRect 11,10,10,50,50\nsetBtnRect 12,80,80,50,50\neventWait %out\nif %out!={result}\nbad\nendif\nclearBtn\nend"
        ))?;
        step(&mut rt, 0)?;
        rt.tick_control(
            16,
            InputFrame {
                buttons_pressed: press,
                pointer_x: 12,
                pointer_y: 15,
                ..Default::default()
            },
        )?;
        if press == buttons::DOWN {
            step(&mut rt, buttons::ENTER)?;
        }
        assert!(rt.vm_sessions_halted());
    }
    Ok(())
}
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn atomic_script_slots_reload_and_delete() -> Result<()> {
    let (_root, mut rt) = runtime(
        "newScriptInteger %v,3
saveSave 2
existSave 2,%yes
if %yes==0
bad
endif
　保存
if %v!=3
bad
endif
setScriptInteger %v,9
loadSave 2
bad",
    )?;
    step(&mut rt, 0)?;
    assert_eq!(step(&mut rt, 0)?["messages"], 1);
    step(&mut rt, buttons::ENTER)?;
    assert_eq!(step(&mut rt, 0)?["messages"], 1);
    assert_eq!(step(&mut rt, 0)?["line"], 7);
    Ok(())
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn text_banks_on_shared_save_mount() -> Result<()> {
    let (root, mut rt) = runtime(
        "addText 2,雪
insertText 2,0,雨
saveText 2,sample.txt
clearText 2
loadText 2,sample.txt
getText 2,1,$word
if $word != 雪
bad
endif
end",
    )?;
    for _ in 0..3 {
        step(&mut rt, 0)?;
    }
    assert!(rt.vm_sessions_halted());
    assert!(!root.path().join("sample.txt").exists());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn reveal_consumes_advance_before_dismissing_text() -> Result<()> {
    let (_root, mut rt) = runtime(
        "setMessSpeed 100\nsetAutoWait 250\nsetFontColor 10,20,30\n【空,voice】「一二三」\ngetTag 0,$tag\nif $tag != voice\nbad\nendif\nend",
    )?;
    step(&mut rt, 0)?;
    let paint = |rt: &crysirror_runtime::Runtime| {
        rt.inspect()["engine"]["layers"]["clients"]["1"]["10002"]["paint"].clone()
    };
    assert_eq!(paint(&rt)["text"], "「");
    assert_eq!(paint(&rt)["color"], json!([10, 20, 30, 255]));
    let saved = rt.snapshot()?;
    step(&mut rt, buttons::ENTER)?;
    assert_eq!(paint(&rt)["text"], "「一二三」");
    assert!(!rt.vm_sessions_halted());
    rt.restore(&saved)?;
    step(&mut rt, buttons::ENTER)?;
    assert!(!rt.vm_sessions_halted());
    step(&mut rt, buttons::ENTER)?;
    assert!(rt.vm_sessions_halted());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn slot_metadata_and_delete_round_trip() -> Result<()> {
    let (_root, mut rt) = runtime(
        "saveSave 3,白
setSaveText 3,雪
getSaveText 3,$v
setSaveProtect 3,1
getSaveProtect 3,%p
if $v != 雪
bad
endif
if %p!=1
bad
endif
setSaveProtect 3,0
deleteSave 3
existSave 3,%present
if %present
bad
endif
end",
    )?;
    for _ in 0..8 {
        step(&mut rt, 0)?;
    }
    assert!(rt.vm_sessions_halted());
    Ok(())
}
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn slot_rejects_changed_script_and_corrupted_data() -> Result<()> {
    for damage in [true, false] {
        let (root, mut rt) = runtime("saveSave 7\n　保存\nloadSave 7\nbad")?;
        step(&mut rt, 0)?;
        step(&mut rt, 0)?;
        fn find(dir: &std::path::Path) -> Option<std::path::PathBuf> {
            for item in std::fs::read_dir(dir).ok()?.flatten() {
                let path = item.path();
                if path.is_dir() {
                    if let Some(p) = find(&path) {
                        return Some(p);
                    }
                } else if item.file_name() == "slot-7.cry" {
                    return Some(path);
                }
            }
            None
        }
        if damage {
            let slot = find(root.path()).context("missing slot")?;
            let mut bytes = std::fs::read(&slot)?;
            *bytes.last_mut().unwrap() ^= 1;
            std::fs::write(slot, bytes)?;
        } else {
            std::fs::write(root.path().join("script/0.txt"), "end")?;
        }
        step(&mut rt, buttons::ENTER)?;
        let err = format!("{:#}", ready(&mut rt).unwrap_err());
        assert!(
            err.contains(if damage {
                "damaged Whale checkpoint"
            } else {
                "Whale scenario changed"
            }),
            "{err}"
        );
        assert_eq!(rt.inspect()["sessions"][0]["native"]["line"], 3);
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn text_lists_and_bounded_regex() -> Result<()> {
    let (_root, mut rt) = runtime(
        "setFileList script
getFileList 0,$file
if $file != 0.txt
bad
endif
regexp_split %n,\"紅,白:青\",\"[,:]\",$first,$second,$last
if %n!=3
bad
endif
if $second != 白
bad
endif
split 4,\"A/B\",/
getText 4,1,$part
if $part != B
bad
endif
end",
    )?;
    step(&mut rt, 0)?;
    step(&mut rt, 0)?;
    assert!(rt.vm_sessions_halted());
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn controls_do_not_fall_through_on_unselected_branches() -> Result<()> {
    let (_root, mut rt) = runtime(
        "setMasterVolume 80
setBgmMute 1
getMasterVolume %n
getBgmMute %b
if %n!=80 || !%b
bad
endif
setAutoWait 60
setAuto 1
　自動
stopMode
　手動
end",
    )?;
    step(&mut rt, 0)?;
    rt.tick_control(62, InputFrame::default())?;
    assert_eq!(step(&mut rt, 0)?["messages"], 2);
    rt.tick_control(5000, InputFrame::default())?;
    assert!(!rt.vm_sessions_halted());
    step(&mut rt, buttons::ENTER)?;
    assert!(rt.vm_sessions_halted());
    Ok(())
}

#[test]
fn guest_callbacks_share_only_the_current_session() -> Result<()> {
    let mut bridge = bridge::Bridge::default();
    let mut flow = Flow::default();
    flow.assign("%i", "9".into())?;
    bridge.scoped(&mut flow, [1280, 720], |vm| {
        vm.run(
            true,
            r#"setScriptInteger("i",getScriptInteger("i")+getScreenWidth())"#,
        )
    })?;
    assert_eq!(flow.value("%i")?, "1289");
    bridge.scoped(&mut flow,[1280,720],|vm|vm.run(false,r#"setScriptInteger("i",getScriptInteger("i")+getScreenHeight()); setScriptString("s","yes");"#))?;
    assert_eq!(flow.value("%i")?, "2009");
    assert_eq!(flow.value("$s")?, "yes");
    assert!(
        bridge
            .scoped(&mut flow, [1280, 720], |vm| vm
                .run(true, "getScriptString('missing')"))
            .is_err()
    );
    assert_eq!(flow.value("$s")?, "yes");
    Ok(())
}
