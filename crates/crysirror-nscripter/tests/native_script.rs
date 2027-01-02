// SPDX-License-Identifier: MPL-2.0
//! Self-authored native source/PNG/WAVE resources; no game bytes or fonts.
use crysirror_core::{
    service::{buttons, InputFrame},
    state::ClientId,
};
use crysirror_runtime::{AdapterRegistry, Runtime};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
fn fixture(script: &str, encrypted: bool) -> (tempfile::TempDir, Runtime) {
    let temp = tempfile::tempdir().unwrap();
    let assets = temp.path().join("assets/game");
    std::fs::create_dir_all(&assets).unwrap();
    let mut bytes = script.as_bytes().to_vec();
    if encrypted {
        for b in &mut bytes {
            *b ^= 0x84;
        }
    }
    let name = if encrypted { "nscript.dat" } else { "0.txt" };
    std::fs::write(assets.join(name), bytes).unwrap();
    let png = crysirror_image::encode_png(&crysirror_image::ImageSurface {
        width: 2,
        height: 2,
        rgba: [50, 100, 200, 128].repeat(4),
    })
    .unwrap();
    std::fs::write(assets.join("pixel.png"), png).unwrap();
    let project=serde_json::from_value(json!({"schema":2,"name":"native-nscript","content_revision":"1","canvas":[640,480],"assets":"assets","clients":[{"name":"native","adapter":"nscripter","game":"authored","asset_prefix":"game","config":{"script":name,"encoding":"utf8","font":"fixture-font"}}]})).unwrap();
    let path = temp.path().join("project.json");
    std::fs::write(&path, serde_json::to_vec(&project).unwrap()).unwrap();
    let mut registry = AdapterRegistry::default();
    crysirror_nscripter::register(&mut registry).unwrap();
    let runtime =
        Runtime::with_registry(project, &path, &temp.path().join("state"), registry).unwrap();
    (temp, runtime)
}
fn diag(r: &Runtime) -> Value {
    r.inspect()["sessions"][0]["native"].clone()
}
fn pump(r: &mut Runtime, ready: impl Fn(&Runtime) -> bool) {
    let until = Instant::now() + Duration::from_secs(3);
    while !ready(r) {
        r.tick(16, InputFrame::default()).unwrap();
        assert!(Instant::now() < until, "{}", diag(r));
        std::thread::sleep(Duration::from_millis(1));
    }
}
fn press(r: &mut Runtime) {
    r.tick(
        16,
        InputFrame {
            buttons_pressed: buttons::ENTER,
            ..Default::default()
        },
    )
    .unwrap();
}
#[test]
fn native_branch_call_loop_text_and_image_use_engine_state_and_distinct_input_edges() {
    let source="*define\ncaption \"Native source\"\nnumalias limit,3\ndefsub twice\ngame\n*start\nmov %0,0\nfor %1=1 to limit\nadd %0,%1\nnext\ngosub *twice,4\nif %0=14 goto *ready : mov %0,-999\nmov %0,-998\n*ready\nbg black,1\nlsp 1,\":a;pixel.png\",0,0\ncsp 1\ncsp 999\nprint 1\nlsp 0,\":a;pixel.png\",10,20\nprint 1\ntextspeed 0\n`初回\\\nmov %2,77\nclick\nend\n*twice\ngetparam %9\nmul %9,2\nadd %0,%9\nreturn\n";
    let (_temp, mut r) = fixture(source, false);
    pump(&mut r, |r| diag(r)["wait"].get("Click").is_some());
    assert_eq!(diag(&r)["integers"]["0"], 14);
    assert!(diag(&r)["integers"]["2"].is_null());
    let inspect = r.inspect();
    let layers = &inspect["engine"]["layers"]["clients"]["1"];
    let prepared = layers["4096"]["paint"]["asset"].as_str().unwrap();
    assert!(prepared.starts_with("__surface/"));
    assert_eq!(diag(&r)["native"]["image_sources"]["4096"], "pixel.png");
    let pixels = r.assets.surface(ClientId(1), prepared).unwrap();
    assert_eq!(pixels.rgba.as_ref(), [50, 100, 200, 128].repeat(4));
    assert_eq!(layers["4096"]["rect"], json!([10.0, 20.0, 2.0, 2.0]));
    assert_eq!(layers["1610612736"]["paint"]["kind"], "glyph_run");
    assert_eq!(
        layers["1610612736"]["paint"]["glyphs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(inspect["engine"]["ui"]["title"][1], "Native source");
    press(&mut r);
    assert_eq!(diag(&r)["integers"]["2"], 77);
    assert_eq!(diag(&r)["halted"], false);
    assert!(r.inspect()["engine"]["layers"]["clients"]["1"]["1610612736"].is_null());
    press(&mut r);
    assert!(r.vm_sessions_halted());
}
#[test]
fn xor_script_and_framework_restore_preserve_native_control_without_faking_original_saves() {
    let (_temp, mut r) = fixture("*start\nmov %0,5\nclick\nadd %0,2\nclick\nend\n", true);
    pump(&mut r, |r| diag(r)["wait"].get("Click").is_some());
    let saved = r.snapshot().unwrap();
    assert!(r.export_original_save(ClientId(1)).is_err());
    press(&mut r);
    assert_eq!(diag(&r)["integers"]["0"], 7);
    r.restore(&saved).unwrap();
    assert_eq!(diag(&r)["integers"]["0"], 5);
    let before = r.snapshot().unwrap();
    assert!(r.restore(b"not a snapshot").is_err());
    assert_eq!(before, r.snapshot().unwrap());
    press(&mut r);
    assert_eq!(diag(&r)["integers"]["0"], 7);
    press(&mut r);
    assert!(r.vm_sessions_halted());
}
#[test]
fn unsupported_native_command_fails_at_its_pc_and_does_not_acknowledge_the_next_instruction() {
    let (_temp, mut r) = fixture("*start\nmov %0,3\nluacall \"x\"\nmov %0,999\nend\n", false);
    let until = Instant::now() + Duration::from_secs(3);
    loop {
        match r.tick(16, InputFrame::default()) {
            Ok(()) => {
                assert!(Instant::now() < until);
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(error) => {
                assert!(format!("{error:#}").contains("luacall"));
                break;
            }
        }
    }
    assert_eq!(diag(&r)["integers"]["0"], 3);
    assert_eq!(diag(&r)["pc"], 1);
}

#[test]
fn native_selection_uses_shared_ui_and_keeps_hidden_choice_ordinals() {
    let (_temp, mut r) = fixture(
        "*start\ntextspeed 0\n`前文/\nselnum %3,\"\",\"Visible second choice\"\nclick\nend\n",
        false,
    );
    pump(&mut r, |r| diag(r)["wait"].get("Choices").is_some());
    let inspect = r.inspect();
    let widgets = &inspect["engine"]["ui"]["clients"]["1"];
    assert!(widgets["1644167169"].is_null());
    assert_eq!(
        widgets["1644167170"]["spec"]["text"],
        "Visible second choice"
    );
    press(&mut r);
    assert_eq!(diag(&r)["integers"]["3"], 1);
    assert_eq!(diag(&r)["text"], "");
    assert!(r.inspect()["engine"]["layers"]["clients"]["1"]["1610612736"].is_null());
    assert_eq!(diag(&r)["halted"], false);
    press(&mut r);
    assert!(r.vm_sessions_halted());
}

#[test]
fn global_metadata_commits_on_shared_worker_and_cold_instance_reads_it() {
    let (temp, mut runtime) = fixture(
        "*define\nglobalon\ngame\n*start\nadd %200,1\nclick\nend\n",
        false,
    );
    pump(&mut runtime, |r| diag(r)["wait"].get("Click").is_some());
    pump(&mut runtime, |r| r.snapshot().is_ok());
    assert_eq!(diag(&runtime)["integers"]["200"], 1);
    let mut registry = AdapterRegistry::default();
    crysirror_nscripter::register(&mut registry).unwrap();
    let mut cold = Runtime::with_registry(
        runtime.project.clone(),
        &temp.path().join("project.json"),
        &temp.path().join("state"),
        registry,
    )
    .unwrap();
    pump(&mut cold, |r| diag(r)["wait"].get("Click").is_some());
    assert_eq!(diag(&cold)["integers"]["200"], 2);
    assert!(cold.export_original_save(ClientId(1)).is_err());
}

#[test]
fn native_background_clears_all_character_slots_and_staging_but_keeps_ordinary_sprites() {
    let (_temp,mut runtime)=fixture("*start\nld l,\":c;pixel.png\",1\nld c,\":c;pixel.png\",1\nld r,\":c;pixel.png\",1\nlsp 7,\":a;pixel.png\",10,20\nprint 1\nclick\nbg white,0\nprint 1\nclick\nld r,\":c;pixel.png\",0\nbg black,1\nprint 1\nclick\nend\n",false);
    pump(&mut runtime, |r| diag(r)["wait"].get("Click").is_some());
    let before = runtime.inspect();
    for id in ["5096", "5097", "5098"] {
        assert!(!before["engine"]["layers"]["clients"]["1"][id].is_null());
    }
    assert!(!before["engine"]["layers"]["clients"]["1"]["4103"].is_null());
    press(&mut runtime);
    let cleared = runtime.inspect();
    for id in ["5096", "5097", "5098"] {
        assert!(cleared["engine"]["layers"]["clients"]["1"][id].is_null());
    }
    assert!(!cleared["engine"]["layers"]["clients"]["1"]["4103"].is_null());
    press(&mut runtime);
    pump(&mut runtime, |r| diag(r)["wait"].get("Click").is_some());
    let after = runtime.inspect();
    for id in ["5096", "5097", "5098"] {
        assert!(after["engine"]["layers"]["clients"]["1"][id].is_null());
        assert!(diag(&runtime)["native"]["image_sources"][id].is_null());
    }
    assert!(!after["engine"]["layers"]["clients"]["1"]["4103"].is_null());
    press(&mut runtime);
    assert!(runtime.vm_sessions_halted());
}

fn run_to_halt(r: &mut Runtime) {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        r.tick(16, InputFrame::default()).unwrap();
        if diag(r)["halted"] == true {
            return;
        }
        assert!(Instant::now() < until, "{}", diag(r));
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn logic_commands_follow_the_original_script_parser() {
    let (_temp, mut r) = fixture(
        concat!(
            "*start\n",
            "dim ?1[2][3]\n",
            "mov ?1[1][2],7\n",
            "mov %1,?1[1][2]\n",
            "atoi %2,\"-42x\"\n",
            "itoa $1,15\n",
            "len %3,\"aあ\"\n",
            "mid $2,\"abcdef\",2,3\n",
            "split \"1,two,3\",\",\",%4,$3,%5\n",
            "sin %6,90\n",
            "rnd2 %7,5,5\n",
            "getversion %8\n",
            "intlimit 9,0,10\n",
            "mov %9,99\n",
            "mov3 %20,1,2,3\n",
            "tablegoto 1,*wrong,*right\n",
            "*wrong\n",
            "mov %10,-1\n",
            "*right\n",
            "jumpf\n",
            "mov %11,-1\n",
            "~\n",
            "mov %12,5\n",
            "fileexist %13,\"pixel.png\"\n",
            "fileexist %14,\"absent.png\"\n",
            "end\n",
        ),
        false,
    );
    run_to_halt(&mut r);
    let ints = diag(&r)["integers"].clone();
    for (name, expected) in [("1", 7), ("2", -42), ("3", 3), ("4", 1), ("5", 3), ("6", 1000), ("7", 5), ("8", 296), ("9", 10), ("20", 1), ("21", 2), ("22", 3), ("12", 5), ("13", 1)] {
        assert_eq!(ints[name], expected, "%{name}: {ints}");
    }
    assert!(ints["10"].is_null() && ints["11"].is_null(), "{ints}");
    assert_eq!(ints["14"].as_i64().unwrap_or(0), 0);
    let strings = diag(&r)["strings"].clone();
    assert_eq!(strings["1"], "15");
    assert_eq!(strings["2"], "cde");
    assert_eq!(strings["3"], "two");
}

#[test]
fn sprites_buttons_and_private_saves_use_engine_state() {
    let (temp, mut r) = fixture(
        concat!(
            "*start\n",
            "lsp 1,\":a;pixel.png\",3,4\n",
            "lsp2 2,\":a;pixel.png\",10,10,200,100,0\n",
            "amsp 1,8,9\n",
            "getsppos 1,%1,%2\n",
            "getspsize 1,%3,%4\n",
            "print 1\n",
            "mov %5,123\n",
            "savegame 1\n",
            "savefileexist %7,2\n",
            "if %7=1 goto *done\n",
            "savegame 2\n",
            "mov %5,0\n",
            "loadgame 1\n",
            "mov %5,-1\n",
            "*done\n",
            "savefileexist %6,1\n",
            "mov %8,%5\n",
            "end\n",
        ),
        false,
    );
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        r.tick(16, InputFrame::default()).unwrap();
        if diag(&r)["halted"] == true {
            break;
        }
        assert!(Instant::now() < until, "{}", diag(&r));
        std::thread::sleep(Duration::from_millis(1));
    }
    let ints = diag(&r)["integers"].clone();
    assert_eq!(ints["1"], 8);
    assert_eq!(ints["2"], 9);
    assert_eq!(ints["3"], 2);
    assert_eq!(ints["4"], 2);
    // Restoring the slot returns to the saved values and program counter.
    assert_eq!(ints["5"], 123, "{ints}");
    assert_eq!(ints["8"], 123, "{ints}");
    assert_eq!(ints["6"], 1);
    assert!(std::fs::read_dir(temp.path().join("state")).is_ok());
}

#[test]
fn native_plugin_commands_dispatch_without_loading_libraries() {
    let (_temp, mut r) = fixture(
        r#"*start
exec_dll "dll\getkey.dll/Init"
exec_dll "getkey.dll/Trans,37,39"
exec_dll "getkey.dll/IsDown,37"
getret %2
exec_dll "fileutil.dll/mkdir savedata"
exec_dll "fileutil.dll/mkdir savedata"
setlayer 2,25,"dll\NSFukuro.dll"
exec_dll "NSFukuro.dll/gaiji,A,pixel.png"
lsp 7,"*2"
layermessage 2,"fontsize,24"
layermessage 2,"clear"
layermessage 2,"fOff"
setlayer 3,30,"anm.dll"
layermessage 3,"free 1"
setlayer 4,50,"screen.dll"
setlayer 5,20,"wcmpg.dll"
lsp 8,"*5"
layermessage 5,"open/example.mpg"
layermessage 5,"setloop/1"
layermessage 5,"getvideowidth"
getret %3
layermessage 5,"close"
mov %4,42
end
"#,
        false,
    );
    run_to_halt(&mut r);
    assert_eq!(diag(&r)["integers"]["4"], 42);
}

#[test]
fn unsupported_plugins_fail_at_dispatch() {
    for call in ["unknown.dll/Init", "getkey.dll/Unknown"] {
        let (_temp, mut r) = fixture(&format!("*start\nexec_dll \"{call}\"\nend\n"), false);
        let until = Instant::now() + Duration::from_secs(3);
        loop {
            if let Err(error) = r.tick(16, InputFrame::default()) {
                assert!(format!("{error:#}").contains("unsupported"), "{error:#}");
                break;
            }
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn numbered_volume_is_visible_to_script_file_checks() {
    let (temp, mut r) = fixture("*start\nnsa\nfileexist %1,\"a/b!\"\nend\n", false);
    let mut data = 15u32.to_le_bytes().to_vec();
    data.extend_from_slice(b"\"a\\b!\"\x03\0\0\0eabc");
    std::fs::write(temp.path().join("assets/game/00.ns2"), data).unwrap();
    run_to_halt(&mut r);
    assert_eq!(diag(&r)["integers"]["1"], 1);
}

#[test]
fn callback_declarations_accept_star_labels() {
    let (_temp, mut r) = fixture(
        "*define\npretextgosub *before\nloadgosub *after\ngame\n*start\nend\n*before\nreturn\n*after\nreturn\n",
        false,
    );
    run_to_halt(&mut r);
}

#[test]
fn getret_reads_physical_key_even_when_filtered() {
    let (_temp, mut r) = fixture(
        "*start\nexec_dll \"getkey.dll/Filter,17\"\nexec_dll \"getkey.dll/IsDown,17\"\ngetret %1\nend\n",
        false,
    );
    let until = Instant::now() + Duration::from_secs(5);
    while diag(&r)["halted"] != true {
        r.tick(16, InputFrame { buttons_down: buttons::CTRL, ..Default::default() }).unwrap();
        assert!(Instant::now() < until);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(diag(&r)["integers"]["1"], 1);
}

#[test]
fn indirect_stack_slots_follow_the_loop_variable() {
    let (_temp, mut r) = fixture(
        "*define\nerrorsave\nmode_wave_demo\nnumalias i,1\ngame\n*start\nfor %i=10 to 12:mov %%i,7:mov $%i,\"ok\":next\nmov %i,12\nmov %3,%%i\nlen %4,$%i\nend\n",
        false,
    );
    run_to_halt(&mut r);
    assert_eq!(diag(&r)["integers"]["3"], 7);
    assert_eq!(diag(&r)["integers"]["4"], 2);
}

#[test]
fn optional_hidden_layers_and_title_button_reset() {
    let (_temp, mut r) = fixture(
        "*start\nlsph 3,\"*8\"\nlsph 4,\":c;>12,10,#112233\",0,0\nspbtn 4,4\nbtndef clear\nmovie stop\nend\n",
        false,
    );
    run_to_halt(&mut r);
}

fn ns2_archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut header = Vec::new();
    for (name, data) in entries {
        header.push(b'"');
        header.extend_from_slice(name.as_bytes());
        header.push(b'"');
        header.extend_from_slice(&(data.len() as u32).to_le_bytes());
    }
    header.push(b'e');
    let start = (4 + header.len()) as u32;
    let mut out = start.to_le_bytes().to_vec();
    out.extend_from_slice(&header);
    for (_, data) in entries {
        out.extend_from_slice(data);
    }
    out
}

#[test]
fn lua_extension_loads_from_ns2_runs_luasub_nested_nsexec_and_variables() {
    let script = concat!(
        "*define\n",
        "nsa\n",
        "numalias target,5\n",
        "game\n",
        "*start\n",
        "mov $2,\":a;pixel.png\"\n",
        "strip_tag $2\n",
        "calc_add target,10,20\n",
        "tag_id mytag,7\n",
        "end\n",
    );
    let system_lua = concat!(
        "NL_dofile(\"lib/helper.lua\")\n",
        "NSExec(\"_luacall reset\")\n",
        "function NSCALL_reset()\n",
        "  NSSetIntValue(9, 42)\n",
        "end\n",
        "NSExec(\"_luasub chk_alias\")\n",
        "function NSCOM_chk_alias()\n",
        "  _alias_val = NSPopInt()\n",
        "end\n",
        "function na(s)\n",
        "  NSExec(\"chk_alias \" .. s)\n",
        "  return _alias_val\n",
        "end\n",
        "NSExec(\"_luasub calc_add\")\n",
        "function NSCOM_calc_add()\n",
        "  local dst = NSPopInt()\n",
        "  NSPopComma()\n",
        "  local a = NSPopInt()\n",
        "  local b = 0\n",
        "  if NSCheckComma() then\n",
        "    NSPopComma()\n",
        "    b = NSPopInt()\n",
        "  end\n",
        "  NSSetIntValue(dst, a + b + NSGetIntValue(9))\n",
        "end\n",
        "NSExec(\"_luasub tag_id\")\n",
        "function NSCOM_tag_id()\n",
        "  local id = NSPopID()\n",
        "  NSPopComma()\n",
        "  local n = NSPopInt()\n",
        "  NSSetStrValue(na(\"target\"), id .. \"=\" .. tostring(n))\n",
        "end\n",
    );
    let helper_lua = concat!(
        "NSExec(\"_luasub strip_tag\")\n",
        "function NSCOM_strip_tag()\n",
        "  local idx = NSPopStrRef()\n",
        "  local s = NSGetStrValue(idx)\n",
        "  NSSetStrValue(idx, string.sub(s, 4))\n",
        "end\n",
    );
    let (temp, mut r) = fixture(script, false);
    let ns2 = ns2_archive(&[
        ("system.lua", system_lua.as_bytes()),
        ("lib\\helper.lua", helper_lua.as_bytes()),
    ]);
    std::fs::write(temp.path().join("assets/game/00.ns2"), ns2).unwrap();
    run_to_halt(&mut r);
    let d = diag(&r);
    assert_eq!(d["integers"]["9"], 42);
    assert_eq!(d["integers"]["5"], 72);
    assert_eq!(d["strings"]["2"], "pixel.png");
    assert_eq!(d["strings"]["5"], "mytag=7");
}

#[test]
fn lua_coroutine_yields_across_frames_for_sprites_update_timer_and_nsexec() {
    let script = concat!(
        "*define\n",
        "nsa\n",
        "game\n",
        "*start\n",
        "animate_sp 3\n",
        "end\n",
    );
    let system_lua = concat!(
        "NSExec(\"_luasub animate_sp\")\n",
        "function NSCOM_animate_sp()\n",
        "  local sp = NSPopInt()\n",
        "  local missing_ok = pcall(NSSpGetInfo, sp)\n",
        "  NSSetIntValue(0, missing_ok and 1 or 0)\n",
        "  NSSpLoad(sp, \":a;pixel.png\")\n",
        "  local w, h = NSSpGetInfo(sp)\n",
        "  NSSetIntValue(1, w)\n",
        "  NSSetIntValue(2, h)\n",
        "  local t0 = NSTimer()\n",
        "  for i = 1, 3 do\n",
        "    NSSpMove(sp, i * 10, i * 5, 200)\n",
        "    NSSpVisible(sp, true)\n",
        "    NSUpdate()\n",
        "    NSExec(\"_wait 10\")\n",
        "  end\n",
        "  local dt = NSTimer() - t0\n",
        "  local x, y = NSSpGetPos(sp)\n",
        "  NSSetIntValue(3, x)\n",
        "  NSSetIntValue(4, y)\n",
        "  NSSetIntValue(5, dt >= 20 and 1 or 0)\n",
        "end\n",
    );
    let (temp, mut r) = fixture(script, false);
    std::fs::write(
        temp.path().join("assets/game/00.ns2"),
        ns2_archive(&[("system.lua", system_lua.as_bytes())]),
    )
    .unwrap();
    run_to_halt(&mut r);
    let d = diag(&r);
    assert_eq!(d["integers"]["0"], 0);
    assert_eq!(d["integers"]["1"], 2);
    assert_eq!(d["integers"]["2"], 2);
    assert_eq!(d["integers"]["3"], 30);
    assert_eq!(d["integers"]["4"], 15);
    assert_eq!(d["integers"]["5"], 1);
}

#[test]
fn lua_text_callback_pretext_tag_load_and_unknown_ns_error() {
    let script = concat!(
        "*define\n",
        "nsa\n",
        "pretextgosub *pre\n",
        "game\n",
        "*start\n",
        "[icon.png/12/34]\n",
        "`hello\\\n",
        "mov %9,1\n",
        "end\n",
        "*pre\n",
        "gettag $0,%1,%2\n",
        "return\n",
        "*after_text\n",
        "bclear\n",
        "bexec $3,%3\n",
        "return\n",
    );
    let system_lua = concat!(
        "NSExec(\"_luacall text\")\n",
        "function NSCALL_text(txt)\n",
        "  NSSetStrValue(4, txt)\n",
        "  NSExec('_puttext \"' .. string.sub(txt, 1, -2) .. '\"')\n",
        "  NSGosub(\"*after_text\")\n",
        "end\n",
    );
    let (temp, mut r) = fixture(script, false);
    std::fs::write(
        temp.path().join("assets/game/00.ns2"),
        ns2_archive(&[("system.lua", system_lua.as_bytes())]),
    )
    .unwrap();
    pump(&mut r, |r| diag(r)["wait"].get("Bexec").is_some());
    assert_eq!(diag(&r)["strings"]["0"], "icon.png");
    assert_eq!(diag(&r)["integers"]["1"], 12);
    assert_eq!(diag(&r)["integers"]["2"], 34);
    assert_eq!(diag(&r)["strings"]["4"], "`hello\\");
    press(&mut r);
    run_to_halt(&mut r);
    assert_eq!(diag(&r)["strings"]["3"], "ENTER");
    assert_eq!(diag(&r)["integers"]["9"], 1);

    // Unknown NS function fails with a clear error naming the function.
    let (temp2, mut r2) = fixture("*define\nnsa\ngame\n*start\nbad_call\nend\n", false);
    std::fs::write(
        temp2.path().join("assets/game/00.ns2"),
        ns2_archive(&[(
            "system.lua",
            b"NSExec(\"_luasub bad_call\")\nfunction NSCOM_bad_call()\n  NSNotImplementedYet()\nend\n",
        )]),
    )
    .unwrap();
    let mut err_msg = String::new();
    for _ in 0..200 {
        match r2.tick(16, InputFrame::default()) {
            Ok(_) => {}
            Err(e) => {
                err_msg = format!("{e:#}");
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(
        err_msg.contains("NSNotImplementedYet"),
        "expected missing function name in error, got: {err_msg}"
    );
}
