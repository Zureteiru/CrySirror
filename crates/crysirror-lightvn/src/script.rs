// SPDX-License-Identifier: MPL-2.0
//! Light.vn UTF-8 scenario statements. Preserve physical line numbers and
//! only dispatch an instruction when control reaches it.
use super::*;
use std::borrow::Cow;
use std::ops::Range;

pub(super) struct Script {
    source: String,
    lines: Vec<Range<usize>>,
    labels: BTreeMap<String, Option<usize>>,
    pub parameters: BTreeMap<String, Vec<String>>,
}
impl Script {
    pub fn bookmark(&self, label: &str) -> Result<usize> {
        self.labels
            .get(label)
            .with_context(|| format!("missing bookmark {label}"))?
            .with_context(|| format!("ambiguous bookmark {label}"))
    }
    pub fn line(&self, pc: usize) -> Option<&str> {
        self.lines.get(pc).map(|r| &self.source[r.clone()])
    }
    pub fn parse(source: String, dict: Option<&Dictionary>) -> Result<Self> {
        ensure!(!source.contains('\0'), "binary scenario");
        let mut lines = Vec::new();
        let mut labels = BTreeMap::new();
        let mut parameters = BTreeMap::new();
        let mut offset = 0;
        let mut block = false;
        for raw in source.split_inclusive('\n') {
            ensure!(
                lines.len() < 250_000 && raw.len() <= 65536,
                "script line limit"
            );
            let line = raw.trim_start_matches('\u{feff}').trim();
            let start = offset + raw.len() - raw.trim_start_matches('\u{feff}').trim_start().len();
            offset += raw.len();
            let line = if block || line.starts_with("/*") {
                block = !line.ends_with("*/");
                ""
            } else if line.starts_with("//") {
                ""
            } else {
                line
            };
            let line = statement(line);
            let mut words = line.trim_start_matches(['~', '～']).split_whitespace();
            if let Some(cmd) = words.next()
                && command(dict, cmd) == "bookmark"
            {
                let label = words.next().context("empty bookmark")?.trim_matches('"');
                ensure!(!label.is_empty(), "empty bookmark at {}", lines.len() + 1);
                // Repeated section markers are valid on fallthrough. Never pick
                // an arbitrary target for an explicit jump or parameter binding.
                labels
                    .entry(label.to_owned())
                    .and_modify(|pc| *pc = None)
                    .or_insert(Some(lines.len() + 1));
                let params = words.map(str::to_owned).collect::<Vec<_>>();
                ensure!(
                    params.len() <= 64 && params.iter().all(|v| v.len() <= 256),
                    "invalid bookmark parameters"
                );
                if !params.is_empty() {
                    parameters.insert(label.into(), params);
                }
            }
            lines.push(start..start + line.len());
        }
        ensure!(!block, "unclosed comment");
        Ok(Self {
            source,
            lines,
            labels,
            parameters,
        })
    }
}

/// Only scan command lines. A narrative quote starts text until end-of-line.
fn boundary(line: &str, pipe: bool) -> Option<usize> {
    if line.starts_with(['"', '-']) {
        return None;
    }
    let mut quoted = false;
    let mut nesting = 0usize;
    let mut escaped = false;
    for (i, c) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            _ if quoted => {}
            '(' => nesting += 1,
            ')' => nesting = nesting.saturating_sub(1),
            '/' if !pipe && line[i..].starts_with("//") && !line[..i].ends_with(':') => {
                return Some(i);
            }
            '|' if pipe
                && nesting == 0
                && !line[i..].starts_with("||")
                && !line[..i].ends_with('|') =>
            {
                return Some(i);
            }
            _ => {}
        }
    }
    None
}
fn statement(line: &str) -> &str {
    let line = boundary(line, false).map_or(line, |i| line[..i].trim_end());
    if matches!(line, "{" | "}" | "~" | "～") {
        ""
    } else {
        line
    }
}
pub(super) fn chain(line: &str) -> Option<(&str, &str)> {
    boundary(line, true).map(|i| (line[..i].trim_end(), line[i + 1..].trim_start()))
}
pub fn command<'a>(dict: Option<&'a Dictionary>, token: &'a str) -> &'a str {
    if let Some(key) = dict.and_then(|d| d.resolve(token)) {
        // Older releases have other IDs for the same commands.
        return match key {
            "btnTouchArea" => "touchArea",
            "btnFilterRange" => "touchFilterRange",
            "onBtnTouch" => "onTouchStart",
            "onBtnNotTouch" => "onTouchExit",
            "btnBasicRes" => "touchableRes",
            "keyTrigger" => "keyDown",
            "sysButton" => "button",
            _ => key,
        };
    }
    match token {
        "バックログ設定" => "backlogConfig",
        "バックログボイス位置" => "backlogVoiceOffset",
        "バックログボイス上書き" => "backlogVoiceOverwrite",
        "バックログ現在話者" => "backlogCurSpeaker",
        "バックログ改ページ接頭辞" | "バックログ改ページ接頭辭" => {
            "backlogNewPagePrefix"
        }
        "バックログスクロール" => "backlog_scroll",
        "バックログ台詞登録" => "backlogAddLines",
        "バックログリセット" => "backlogReset",
        "バックログ続く文章追加" => "backlogAddLineCont",
        "続行時文字進行通常" => "restoreReadOnContinue",
        "九絵" => "ninecg",
        "合成画像登録" => "textureCreate",
        "マスク" => "mask",
        "マスク反映" => "applyMask",
        "マスク反映2" => "applyMask2",
        "マスク自動反映" => "autoApplyMask",
        "マスク自動反映2" => "autoApplyMask2",
        "画像品質" => "imageQuality",
        "画像全体品質" => "imageDefaultQuality",
        "スクリーンイン" => "screenIn",
        "スクリーンアウト" => "screenOut",
        "並列スクリプト" => "parallel_script",
        "状態更新機" => "stateLoop",
        "状態" => "state",
        "下位スクリプト一時停止" => "pauseLowerScripts",
        "臨時全域変数" => "temp_globalvar",
        "ロールバック" => "rollback",
        "ロールバック時点" => "rollback_point",
        "ロールバック時点クリア" => "rollback_points_clear",
        "ロールバック時点最大" => "rollback_points_max",
        "ロールバック時点自動登録" => "rollback_point_AutoAdd",
        "スクリプト読み込み方式" => "scriptReadType",
        "描画許可" => "allowRender",
        "演出目録追加" => "tweenListAdd",
        "トラックバー" => "trackbar",
        "セーブ除外範囲" => "noSaveRange",
        "セーブ画像除外範囲" => "noSaveSSRange",
        "全域変数" => "globalvar",
        "全域変数保存" => "saveGlobalVars",
        "システム変数" => "systemvar",
        "システム変数保存" => "saveSystemVars",
        "自動カメラ付着" => "autoOnCamera",
        "カメラ初期化" => "cameraReset",
        "イベント" => "event",
        "ダイアログスクリプト登録" => "setDialogScript",
        "ダイアログ結果" => "dialogResult",
        "画面領域開始" => "screenSpaceStart",
        "画面領域終了" => "screenSpaceFin",
        "画面領域上書き" => "screenSpaceOverwrite",
        "ループ" => "loop",
        "保存変数" => "datavar",
        "セーブ" => "save",
        "ロード" => "load",
        "セーブ削除" => "savedelete",
        "クイックセーブ" => "quickSave",
        "クイックロード" => "quickLoad",
        "セーブ情報継承" => "waitSaveDataFetch",
        "セーブ文章形式" => "saveTextMethod",
        "動画" => "movie",
        "動画クロマキー" => "movieChromakey",
        "動画更新" => "setMovie",
        "動画終了形式" => "movieFinishType",
        "背景音自動継続" => "bgmAutoContinue",
        "スクリーン" => "screen",
        "タイトル追加文字列" => "setTitleSuffix",
        "クリア色" => "clearRGB",
        "ウインドウクリア色" => "windowClearRGB",
        "マウスカーソル" => "mouseCursor",
        "マウスカーソル自動隠匿" => "mouseCursorAutoHide",
        "プリーロード" => "preLoad",
        "未使用素材開放" => "releaseUnusedMemory",
        "未使用素材自動開放" => "releaseUnusedMemoryAutoBound",
        "台詞情報種類" => "textTableColumn",
        "台詞情報登録" => "textTableLoad",
        "台詞情報新文章" => "textTableLine",
        "台詞情報追加文章" => "textTableLineCont",
        "文字自動送り" => "textAutoIndent",
        "文字禁則行頭" => "textDisallowStart",
        "文字禁則行末" => "textDisallowEnd",
        "文字方向" => "textDir",
        "文字窓スキン" => "textboxSkin",
        "文字窓待機絵" => "textWaitIcon",
        "文字出力効果" => "textFlowEffect",
        "文字反復出力" => "textRepeat",
        "文字読後透明度" => "textReadAlpha",
        "文字進行形式" => "textReadVersion",
        "文字進行スキップ" => "textReadSkip",
        "文字進行オート" => "textReadAuto",
        "文字進行通常" => "textReadNormal",
        "文字進行通常強制" => "textReadNormalForce",
        "文字スキップ方式" => "textSkipMode",
        "文字色既読" => "textColourSkippable",
        "文字超過自動待機" => "textOverflowAutoWait",
        "アニメ登録" => "animation",
        "アニメ登録簡易" => "animationEx",
        "アニメシート登録" => "animationSheet",
        "アニメ一時停止" => "animationPause",
        "アニメ再生" => "animationPlay",
        "変数変化" => "varChange",
        "変数変化2" => "varChange2",
        "変数式確認機" => "varChecker",
        "消滅時" => "onDestroy",
        "速度x" => "speedx",
        "速度y" => "speedy",
        "速度z" => "speedz",
        "加速度x" => "accelerationx",
        "加速度y" => "accelerationy",
        "加速度z" => "accelerationz",
        "配列変数初期化" => "clearVarContents",
        "移動z" => "movez",
        "移動r" => "mover",
        "移動xyz" => "movexyz",
        "移動xyr" => "movexyr",
        "方向移動x" => "localmovex",
        "方向移動y" => "localmovey",
        "方向移動z" => "localmovez",
        "色調" => "rgb",
        "hsl色調" => "hsl",
        "焦点" => "origin",
        "画像反転" => "inverse",
        "親子" => "parentChild",
        "変化終了" => "tweenEnd",
        "全変化完了" => "finishTweens",
        "ブレンドモード" => "blendMode",
        "個体" => "empty",
        "方形画像登録" => "textureCreateRect",
        "キーダウン" => "keyDown",
        "キーアップ" => "keyUp",
        "キー長押し" => "keyPress",
        "キートリガー初期化" => "keyTriggerReset",
        "キートリガー活性化" => "keyTriggersActive",
        "入力禁止" => "inputLock",
        "砂時計" => "timer",
        "禁止スクリプト追加" => "scriptPrevent",
        "禁止スクリプト解除" => "scriptAllow",
        "禁止スクリプト全解除" => "scriptAllowAll",
        "スクリプト番号確認" => "checkScriptIndex",
        "番号スクリプトジャンプ" => "srcScriptJump",
        "続行" => "continueRead",
        "ダイアログ" => "dialog",
        "システムダイアログ" => "SystemDialog",
        "音源確認機" => "soundChecker",
        "反復区間" => "loopRegion",
        "ボイス再生形式" => "voicePlayType",
        "ボイス再生" => "voiceReplay",
        "背景ボイス" => "bgvoice",
        "自動ボイス登録" => "setAutoVoice",
        "自動ボイス" => "autoVoice",
        "反応範囲" => "touchArea",
        "画面内反応範囲" => "touchAreaScreen",
        "反応透明度" => "touchAlpha",
        "タッチ開始時" => "onTouchStart",
        "タッチ終了時" => "onTouchExit",
        "タッチ状態強制" => "touchStateForce",
        "ハイライト条件" => "highlight_if",
        "タッチ処理順位" => "touchFilterRange",
        "遅延消滅" => "delayedDestroy",
        "クリア" => "clear",
        "文字消去" => "textPop",
        "名前変更" => "nameChange",
        "最終ジャンプ" => "finaljump",
        "スクリプト終了原点回帰" => "script_fin_return_to_main",
        "マクロ" => "macro",
        "コマンドマクロ" => "commandMacro",
        "文字マクロ" => "stringMacro",
        "マクロ反映" => "macroApply",
        "一時停止" => "pause",
        "再生続行" => "play",
        "音量" => "volume",
        "変数消去" => "eraseVars",
        "変数消去2" | "删除变量2" => "eraseVars2",
        "変数クリア" => "clearVars",
        "ゲームエンド" => "endGame",
        "システムメッセージ" => "SystemMessage",
        "システムエラ" => "SystemError",
        "システムログ" => "SystemLog",
        "文章消去" => "textClear",
        "文字" => "text",
        "文字窓" => "textbox",
        "使用文字窓" => "useTextbox",
        "文字太字" => "textBold",
        "文字斜体" => "textItalic",
        "文字ワードラップ" => "textWordWrap",
        "文字陰" => "textShadow",
        "文字行サイズ" => "textLineSize",
        "文字送り" => "textIndent",
        "文字速度" => "textSpeed",
        "文字追加間隔" => "textExtraSpacing",
        "文字フォント" => "textFont",
        "文字整列" => "textAlignment",
        "文字自動待機" => "textAutoWait",
        "文字自動改行" => "textAutoNewline",
        "文字再度出力" => "textRedisplay",
        "文字サイズ" => "textSize",
        "文字色" => "textColour",
        "レイヤ" => "layer",
        "移動x" => "movex",
        "移動y" => "movey",
        "回転x" => "rotatex",
        "回転y" => "rotatey",
        "回転z" => "rotatez",
        "拡大" => "zoom",
        "拡大x" => "zoomx",
        "拡大y" => "zoomy",
        "拡大z" => "zoomz",
        "回転" => "rotate",
        "ボタン" => "button",
        "ボタン文字" => "btnText",
        "タッチ素材設定" => "touchableRes",
        "ボタングループ化" => "setButtonGroup",
        "背景" => "bg",
        "絵" => "cg",
        "画像" => "image",
        "移動" => "move",
        "透明度" => "alpha",
        "イン" => "fadein",
        "アウト" => "fadeout",
        "待機" => "wait",
        "栞" => "bookmark",
        "ジャンプ" => "jump",
        "スクリプト" => "script",
        "スクリプト終了" => "script_fin",
        "背景音" => "bgm",
        "ボイス" => "voice",
        "効果音" => "soundEffect",
        "変数" => "var",
        "違ってももし" => "elseif",
        "反復実行" => "forRun",
        "もし" => "if",
        "違ったら" => "else",
        _ => token,
    }
}

// The tokenizer returns borrowed slices and removes a quoted operand's
// delimiters. Preserve the difference between a literal and a forwarded local.
pub(super) fn quoted(line: &str, operand: &str) -> bool {
    (operand.as_ptr() as usize)
        .checked_sub(line.as_ptr() as usize)
        .is_some_and(|i| {
            i > 0
                && i <= line.len()
                && line.as_bytes()[i - 1] == b'"'
                && line.as_bytes().get(i + operand.len()) == Some(&b'"')
        })
}

/// The early releases also write an operand as `'text'` or `'text`. Gives the
/// line with double quotes, which all later steps read.
pub fn double_quotes(line: &str) -> Cow<'_, str> {
    if !line.contains('\'') {
        return Cow::Borrowed(line);
    }
    let mut out = String::with_capacity(line.len() + 8);
    let (mut double, mut single, mut last) = (false, false, '\0');
    for c in line.chars() {
        match c {
            '"' if single => out.push_str("\\\""),
            '\'' if single || (!double && last.is_whitespace()) => {
                single = !single;
                out.push('"');
            }
            _ => {
                double ^= c == '"' && last != '\\';
                out.push(c);
            }
        }
        last = c;
    }
    if single {
        out.push('"');
    }
    Cow::Owned(out)
}

pub fn tokens(line: &str) -> Result<Vec<&str>> {
    let mut result = Vec::new();
    let mut line = line.trim_start();
    while !line.is_empty() && !line.starts_with("//") {
        ensure!(result.len() < 256, "argument limit");
        if let Some(s) = line.strip_prefix('"') {
            let Some((end, _)) = s
                .match_indices('"')
                .find(|(i, _)| s[..*i].bytes().rev().take_while(|b| *b == b'\\').count() % 2 == 0)
            else {
                // The last text of a command needs no closing quote.
                result.push(s.trim_end());
                break;
            };
            let (arg, rest) = (&s[..end], &s[end + 1..]);
            if result
                .last()
                .is_some_and(|x| matches!(*x, "=" | "+=" | "+" | "-" | "*" | "/" | "==" | "!="))
            {
                result.push(&line[..arg.len() + 2]);
            } else {
                result.push(arg);
            }
            line = rest.trim_start();
        } else {
            // Keep nested expressions and quoted function arguments whole.
            let mut depth = 0;
            let mut quote = false;
            let mut end = line.len();
            for (i, c) in line.char_indices() {
                match c {
                    '"' => quote = !quote,
                    _ if quote => {}
                    '(' => depth += 1,
                    ')' => {
                        ensure!(depth > 0, "unmatched ')'");
                        depth -= 1;
                    }
                    c if depth == 0 && c.is_whitespace() => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
            }
            ensure!(!quote && depth == 0, "incomplete expression");
            result.push(&line[..end]);
            line = line[end..].trim_start();
        }
    }
    Ok(result)
}

pub fn assign(
    state: &mut State,
    host: &mut dyn HostServices,
    client: ClientId,
    args: &[&str],
    dict: Option<&Dictionary>,
) -> Result<()> {
    let [key, op, values @ ..] = args else {
        bail!("invalid var statement")
    };
    ensure!(!values.is_empty() && key.len() <= 256, "invalid variable");
    ensure!(
        state.vars.len() < 4096 || state.vars.contains_key(*key),
        "variable limit"
    );
    use expr::Value;
    let b = expr::eval(&values.join(" "), state, host, client, dict)?;
    let indexed = if let Some((base, sub)) = key.strip_suffix(']').and_then(|s| s.rsplit_once('['))
    {
        Some((
            expr::eval(base, state, host, client, dict)?,
            expr::eval(sub, state, host, client, dict)?,
        ))
    } else {
        None
    };
    let v = if *op == "=" {
        b
    } else {
        let a = if let Some((obj, k)) = &indexed {
            state.heap.at(obj, k)?
        } else {
            state.vars.get(*key).cloned().unwrap_or(Value::Num(0.))
        };
        let op = op.strip_suffix('=').context("assignment operator")?;
        ensure!(
            matches!(op, "+" | "-" | "*" | "/" | "%"),
            "invalid assignment"
        );
        a.binary(op, b)?
    };
    if let Some((obj, k)) = indexed {
        state.heap.put(&obj, k, v)?;
    } else {
        state.vars.insert((*key).into(), v);
    }
    state.collect_heap(true)?;
    Ok(())
}
pub fn branch<'a>(
    state: &mut State,
    host: &mut dyn HostServices,
    client: ClientId,
    dict: Option<&Dictionary>,
    args: &'a [&'a str],
) -> Result<&'a [&'a str]> {
    let compare;
    let (condition, then) = match args {
        // The early releases have three operands, without parentheses.
        [
            a,
            op @ ("==" | "!=" | "<" | "<=" | ">" | ">="),
            b,
            then @ ..,
        ] => {
            compare = format!("{a} {op} {b}");
            (compare.as_str(), then)
        }
        [condition, then @ ..] => (*condition, then),
        [] => bail!("invalid if statement"),
    };
    state.migrate_global_default(dict, condition, then);
    let pass = state.evaluate(host, client, dict, condition)? != 0;
    let end = then
        .iter()
        .position(|s| command(dict, s) == "else")
        .unwrap_or(then.len());
    state.at.condition = (end == then.len()).then_some(pass);
    Ok(if pass {
        &then[..end]
    } else {
        then.get(end + 1..).unwrap_or_default()
    })
}
#[test]
fn single_quotes_hold_an_operand() {
    for (line, want) in [
        ("macro box 'script a.txt x'", "macro box \"script a.txt x\""),
        ("text a 0 0 '{{_name}}", "text a 0 0 \"{{_name}}\""),
        ("if _name == '' jump b", "if _name == \"\" jump b"),
        ("text a 'say \"b\"'", "text a \"say \\\"b\\\"\""),
        ("\"It is 'here' now", "\"It is 'here' now"),
        ("isn't", "isn't"),
    ] {
        assert_eq!(double_quotes(line), want);
    }
}

#[test]
fn physical_lines_and_branches() -> Result<()> {
    let code = Script::parse(
        "\u{feff}  //intro\r\n  栞 first\r\n/*\n栞 first\n*/\n~待機 12\n".into(),
        None,
    )?;
    assert_eq!(code.bookmark("first")?, 2);
    assert_eq!(code.line(3), Some(""));
    assert_eq!(code.line(5), Some("~待機 12"));
    assert!(
        Script::parse("栞 b\n栞 b".into(), None)?
            .bookmark("b")
            .is_err()
    );
    assert_eq!(
        tokens("bg wall \"img a.png\" // c")?,
        ["bg", "wall", "img a.png"]
    );
    use expr::tests::{Probe, fixture};
    let mut v = fixture();
    assign(&mut v, &mut Probe, ClientId(1), &["x", "=", "2"], None)?;
    assign(&mut v, &mut Probe, ClientId(1), &["x", "*=", "4"], None)?;
    let args = tokens("(x == 8) jump a 違ったら jump b")?;
    assert_eq!(
        branch(&mut v, &mut Probe, ClientId(1), None, &args)?,
        ["jump", "a"]
    );
    let args = tokens("x < 8 jump a 違ったら jump b")?;
    let taken = branch(&mut v, &mut Probe, ClientId(1), None, &args)?;
    assert_eq!(taken, ["jump", "b"]);
    assert!(assign(&mut v, &mut Probe, ClientId(1), &["x", "/=", "0"], None).is_err());
    Ok(())
}

/// The numeric suffix selects relative motion and is not part of the ID.
pub(super) fn motion_command<'a>(
    dict: Option<&'a Dictionary>,
    token: &'a str,
) -> Option<(&'a str, bool)> {
    let (base, relative) = token
        .strip_suffix('2')
        .map_or((token, false), |s| (s, true));
    let op = command(dict, base);
    match op {
        "move" | "movex" | "movey" | "movez" | "mover" | "movexyr" | "movexyz" | "rotate"
        | "rotatex" | "rotatey" | "rotatez" | "alpha" | "rgb" | "zoom" | "zoomx" | "zoomy"
        | "zoomz" => Some((op, relative)),
        "hsl" | "localmovex" | "localmovey" | "localmovez" | "fadein" | "fadeout" if !relative => {
            Some((op, false))
        }
        _ => None,
    }
}

pub(super) fn acceleration(mode: u8) -> Result<crysirror_scene::layer::Easing> {
    use crysirror_scene::easing::{Curve, Side};
    use crysirror_scene::layer::Easing;
    let curve = match mode {
        0 | 1 => Easing::Linear,
        2..=19 => Easing::Penner {
            curve: [
                Curve::Quad,
                Curve::Cubic,
                Curve::Quart,
                Curve::Back,
                Curve::Elastic,
                Curve::Bounce,
            ][usize::from((mode - 2) / 3)],
            side: [Side::In, Side::Out, Side::InOut][usize::from((mode - 2) % 3)],
        },
        _ => bail!("unsupported acceleration a{mode}"),
    };
    Ok(curve)
}

impl Player {
    pub(super) fn motion_easing(
        &mut self,
        h: &mut dyn HostServices,
        token: &str,
    ) -> Result<crysirror_scene::layer::Easing> {
        let term = token.strip_prefix('a').context("invalid acceleration")?;
        // Bookmark parameters can forward the complete option, e.g. a3,
        // or just its numeric value. Only accept it in an easing position.
        let value = expr::eval(term, &mut self.s, h, self.id, self.dict.as_deref())?;
        let mode = match value {
            expr::Value::Text(s) => s
                .strip_prefix('a')
                .context("expected acceleration code")?
                .parse::<u8>()?,
            n => u8::try_from(n.integer()?)?,
        };
        acceleration(mode)
    }
    pub(super) fn motion(
        &mut self,
        host: &mut dyn HostServices,
        layer_id: u32,
        token: &str,
        args: &[&str],
    ) -> Result<(u64, Vec<serde_json::Value>)> {
        self.motion_segments(host, layer_id, token, args, 1)
    }
    pub(super) fn motion_segments(
        &mut self,
        host: &mut dyn HostServices,
        layer_id: u32,
        token: &str,
        args: &[&str],
        segments: u32,
    ) -> Result<(u64, Vec<serde_json::Value>)> {
        // The host clock is in whole milliseconds. Round the complete
        // reversing sequence once, never each fractional half-step.
        let duration_ms = |host: &mut dyn HostServices,
                           state: &mut State,
                           id: ClientId,
                           dict: Option<&Dictionary>,
                           term: Option<&&str>|
         -> Result<u64> {
            let Some(term) = term else { return Ok(0) };
            let ms = expr::eval(term, state, host, id, dict)?.num()?;
            ensure!(
                (0.0..=f64::from(i32::MAX)).contains(&ms),
                "invalid motion duration"
            );
            Ok((ms * f64::from(segments)).ceil() as u64)
        };
        let commands = self.dict.clone();
        let dict = commands.as_deref();
        let (op, relative) = motion_command(dict, token).context("unsupported picture motion")?;
        // Relative coordinates start from the sampled layer, including
        // incomplete motions. The host owns interpolation and track lifetime.
        let current = if relative {
            use crysirror_core::service::EngineQuery;
            let layer: serde_json::Value =
                serde_json::from_slice(&host.query_engine(self.id, EngineQuery::Layer(layer_id))?)?;
            ensure!(layer["id"] == layer_id, "missing motion layer");
            Some(layer)
        } else {
            None
        };

        let mut num = |s: &str| self.s.evaluate(host, self.id, dict, s);
        let mut tracks = Vec::new();
        let count = match (op, args) {
            ("movez" | "mover", [z, ..]) => {
                tracks.push((
                    "z",
                    f64::from(num(z)?) * if op == "mover" { 100. } else { 1. },
                ));
                1
            }
            ("movexyz" | "movexyr", [x, y, z, ..]) => {
                tracks.push(("x", f64::from(num(x)?)));
                tracks.push(("y", f64::from(num(y)?)));
                tracks.push((
                    "z",
                    f64::from(num(z)?) * if op == "movexyr" { 100. } else { 1. },
                ));
                3
            }
            ("localmovex" | "localmovey" | "localmovez", [n, ..]) => {
                let axis = match op {
                    "localmovex" => 0,
                    "localmovey" => 1,
                    _ => 2,
                };
                let mut point = [0.; 3];
                point[axis] = num(n)? as f32;
                let duration = duration_ms(host, &mut self.s, self.id, dict, args.get(1))?;
                ensure!(args.len() <= 2, "invalid local motion");
                let vector = objects::transform(host, self.id, layer_id, Some(point))?;
                let layer: crysirror_scene::layer::LayerSpec =
                    serde_json::from_slice(&host.query_engine(
                        self.id,
                        crysirror_core::service::EngineQuery::Layer(layer_id),
                    )?)?;
                ensure!(layer.parent.is_none(), "local motion on a parented layer");
                let mut ops = vec![];
                for ((property, offset), base) in ["x", "y", "z"].into_iter().zip(vector).zip([
                    layer.rect[0],
                    layer.rect[1],
                    layer.transform.z,
                ]) {
                    ops.push(json!({"op":"begin_motion","id":layer_id,"track":{"property":property,"to":f64::from(base)+offset,"duration":duration}}));
                }
                return Ok((duration, ops));
            }
            ("hsl", [h, s, l, ..]) => {
                let (h, s, l) = (num(h)?, num(s)?, num(l)?);
                ensure!(
                    (0..=360).contains(&h) && (0..=100).contains(&s) && (0..=100).contains(&l),
                    "invalid Light.vn HSL"
                );
                let color = crysirror_image::pixel_edit::filters::from_hsl([
                    f64::from(h) / 360.,
                    f64::from(s) / 100.,
                    f64::from(l) / 100.,
                ]);
                for (k, v) in ["multiply_red", "multiply_green", "multiply_blue"]
                    .into_iter()
                    .zip(color)
                {
                    tracks.push((k, f64::from(v) / 255.));
                }
                3
            }
            ("rgb", [first, ..]) => {
                let (color, count) = if first.starts_with('#') {
                    let [r, g, b, a] = lettering::colour(&[*first])?;
                    ensure!(a == 255, "unsupported RGB alpha");
                    ([r, g, b].map(i32::from), 1)
                } else {
                    let [r, g, b, ..] = args else {
                        bail!("missing RGB")
                    };
                    ([num(r)?, num(g)?, num(b)?], 3)
                };
                for (index, (k, v)) in ["multiply_red", "multiply_green", "multiply_blue"]
                    .into_iter()
                    .zip(color)
                    .enumerate()
                {
                    let value = f64::from(v) / 255.;
                    let target = if let Some(layer) = &current {
                        let origin = layer["filter"]["multiply"][index].as_f64().unwrap_or(1.);
                        (origin + value).clamp(0., 1.)
                    } else {
                        ensure!((0..=255).contains(&v), "invalid RGB component");
                        value
                    };
                    tracks.push((k, target));
                }
                count
            }
            ("move", [x, y, ..]) => {
                tracks.push(("x", f64::from(num(x)?)));
                tracks.push(("y", f64::from(num(y)?)));
                2
            }
            ("movex" | "movey", [n, ..]) => {
                tracks.push((if op == "movex" { "x" } else { "y" }, f64::from(num(n)?)));
                1
            }
            ("alpha", [n, ..]) => {
                tracks.push(("opacity", f64::from(num(n)?)));
                1
            }
            ("fadein" | "fadeout", _) => {
                tracks.push(("opacity", if op == "fadein" { 255. } else { 0. }));
                0
            }
            ("rotate" | "rotatex" | "rotatey" | "rotatez", [n, ..]) => {
                let axis = match op {
                    "rotatex" => "rotation_x",
                    "rotatey" => "rotation_y",
                    _ => "rotation_z",
                };
                tracks.push((axis, f64::from(num(n)?).to_radians()));
                1
            }
            ("zoom" | "zoomx" | "zoomy" | "zoomz", [_, ..]) => {
                let count = if op == "zoom" {
                    args.iter().take_while(|v| v.ends_with('%')).count().max(1)
                } else {
                    1
                };
                ensure!(count <= 3, "invalid zoom axes");
                let axes = match op {
                    "zoomy" => ["scale_y", "scale_x", "scale_z"],
                    "zoomz" => ["scale_z", "scale_y", "scale_x"],
                    _ => ["scale_x", "scale_y", "scale_z"],
                };
                for (value, axis) in args[..count].iter().zip(axes) {
                    let ratio = f64::from(num(value.strip_suffix('%').unwrap_or(value))?) / 100.;
                    tracks.push((axis, ratio));
                    if op == "zoom" && count == 1 {
                        tracks.push(("scale_y", ratio));
                    }
                }
                count
            }
            _ => bail!("invalid {token} motion operands"),
        };
        // Native acceleration groups use increasing, decreasing, and combined
        // curves. Delegate interpolation to the shared motion tracks.
        let (args, easing) = if args.len() == count + 2 {
            let curve = self.motion_easing(host, args[count + 1])?;
            (&args[..count + 1], curve)
        } else {
            (args, crysirror_scene::layer::Easing::Linear)
        };
        // Evaluate duration once even for a multi-axis move or zoom.
        ensure!(
            args.len() <= count + 1,
            "unsupported {token} motion options"
        );
        let duration = duration_ms(
            host,
            &mut self.s,
            self.id,
            self.dict.as_deref(),
            args.get(count),
        )?;
        let mut ops = Vec::with_capacity(tracks.len());
        for (property, mut to) in tracks {
            if op != "rgb"
                && let Some(layer) = &current
            {
                let base = match property {
                    "x" => &layer["rect"][0],
                    "y" => &layer["rect"][1],
                    "z" => &layer["transform"]["z"],
                    "opacity" => &layer["opacity"],
                    "scale_x" | "scale_y" | "scale_z" => &layer["transform"][property],
                    "rotation_x" => &layer["transform"]["rotate_x"],
                    "rotation_y" => &layer["transform"]["rotate_y"],
                    "rotation_z" => &layer["transform"]["rotate"],
                    _ => bail!("unsupported relative motion {property}"),
                };
                to += base.as_f64().context("missing motion origin")?;
            }
            ensure!(
                property != "opacity" || (0.0..=255.).contains(&to),
                "invalid opacity"
            );
            if property == "z" && duration == 0 {
                ops.push(json!({"op":"set_order","id":layer_id,"order":[(to/100.).round() as i32,layer_id]}));
            }
            ops.push(json!({"op":"begin_motion","id":layer_id,"track":{"property":property,"to":to,"duration":duration,"easing":easing}}));
        }
        Ok((duration, ops))
    }
}

#[test]
fn motion_receipts_and_frame_edges() -> Result<()> {
    use crysirror_core::{
        Result as CoreResult,
        service::{EngineQuery, FileSystem},
        state::Command,
    };
    #[derive(Default)]
    struct Host {
        now: u64,
        batches: Vec<serde_json::Value>,
    }
    impl FileSystem for Host {
        fn read(&mut self, _: ClientId, _: &VfsPath) -> CoreResult<Vec<u8>> {
            unreachable!()
        }
        fn write_atomic(&mut self, _: ClientId, _: &VfsPath, _: &[u8]) -> CoreResult<()> {
            unreachable!()
        }
    }
    use crysirror_core::service::{SimpleTextPlacement, TextExtent, TextMeasurement};
    impl TextMeasurement for Host {
        fn measure_simple(&self, _: &str, size: f32, text: &str) -> CoreResult<TextExtent> {
            Ok(TextExtent {
                advance: size * text.chars().count() as f32,
                line_height: size,
                ascent: size,
                descent: 0.,
            })
        }
        fn position_wrapped(
            &self,
            _: &str,
            size: u16,
            text: &str,
            bounds: [u32; 2],
        ) -> CoreResult<Vec<SimpleTextPlacement>> {
            let columns = bounds[0] / u32::from(size);
            let count = columns * (bounds[1] / u32::from(size));
            Ok(text
                .chars()
                .take(count as usize)
                .enumerate()
                .map(|(i, character)| SimpleTextPlacement {
                    character,
                    baseline: [
                        (i as u32 % columns) as f32 * f32::from(size),
                        (1 + i as u32 / columns) as f32 * f32::from(size),
                    ],
                })
                .collect())
        }
    }
    impl HostServices for Host {
        fn text_measurement(&mut self, _: ClientId) -> CoreResult<Arc<dyn TextMeasurement>> {
            Ok(Arc::new(Host::default()))
        }
        fn submit(&mut self, _: ClientId, _: &[Command]) -> CoreResult<()> {
            unreachable!()
        }
        fn now_ms(&self) -> u64 {
            self.now
        }
        fn query_engine(&mut self, c: ClientId, q: EngineQuery) -> CoreResult<Vec<u8>> {
            assert_eq!(c, ClientId(3));
            if let EngineQuery::Layer(id) = q
                && id != 42
            {
                return Ok(serde_json::to_vec(&json!({"id":id,"rect":[1,2,16,20]})).unwrap());
            }
            assert!(matches!(q, EngineQuery::Layer(42)));
            Ok(serde_json::to_vec(&json!({"id":42,"rect":[5,7,16,24],"transform":{"scale_x":1.0,"scale_y":0.5,"scale_z":2.0}})).unwrap())
        }
        fn submit_engine(&mut self, c: ClientId, schema: u32, data: &[u8]) -> CoreResult<()> {
            assert_eq!((c, schema), (ClientId(3), 1));
            self.batches.push(serde_json::from_slice(data).unwrap());
            Ok(())
        }
    }
    let mut host = Host::default();
    let id = ClientId(3);
    let c = Config {
        scripts: "Scripts".into(),
        entry: "a.txt".into(),
        commands: None,
        canvas: [640, 480],
    };
    let mut s = State::new(&c)?;
    s.pictures.insert("sprite".into(), Picture { id: 42 });
    let source = r#"var first = lvKeyDown("a")
if (lvKeyPressed("a")) 移動2 sprite +5 -3 lvRandom(10, 20)
拡大 sprite 50% 80%
.回転z sprite 90 20
var second = lvKeyDown("a")
wait"#;
    let mut player = Player {
        id,
        c,
        s,
        dict: None,
        script: Some(Arc::new(Script::parse(source.to_owned(), None)?)),
        loading: None,
        table: None,
        pending: None,
        pool: TaskPool::new("test-lightvn", 1, 3)?,
        audio: PreparedAudioChannels::new(id),
    };
    player.dict=Some(Arc::new(crate::commands::Dictionary::parse(
        br#"<ScriptStrings><Commands><Command cmd="breakpoint"><explanation lang="eng" name="breakpoint"/></Command></Commands></ScriptStrings>"#,
    )?));
    assert!(player.execute(&mut host, "nonexistent").is_err());
    player.execute(&mut host, "errorOnNoCommandMatch false")?;
    player.execute(&mut host, "nonexistent")?;
    assert_eq!(player.s.last_unmatched.as_deref(), Some("nonexistent"));
    assert!(player.execute(&mut host, "breakpoint invalid").is_err());
    player.execute(&mut host, "breakpoint")?;
    assert_eq!(player.s.last_breakpoint, Some(0));
    player.execute(&mut host, "errorOnNoCommandMatch true")?;
    assert!(
        player
            .execute(&mut host, "open file:///tmp/untrusted")
            .is_err()
    );
    player.dict = None;
    let held = InputFrame {
        buttons_down: buttons::KEY_A,
        ..Default::default()
    };
    assert_eq!(player.tick(&mut host, held, 10)?, VmYield::WaitUntil(20));
    assert_eq!(host.batches.len(), 3);
    let motion = &host.batches[0]["layers"];
    assert_eq!(motion[0]["track"]["to"], 10.0);
    assert_eq!(motion[1]["track"]["to"], 4.0);
    assert_eq!(
        motion[0]["track"]["duration"],
        motion[1]["track"]["duration"]
    );
    assert_eq!(host.batches[1]["layers"][0]["track"]["to"], 0.5);
    assert_eq!(host.batches[1]["layers"][1]["track"]["to"], 0.8);
    assert_eq!(
        host.batches[2]["layers"][0]["track"]["to"],
        std::f64::consts::FRAC_PI_2
    );
    let (duration, channels) =
        player.motion(&mut host, 10, "hsl色調", &["0", "100", "50", "20"])?;
    assert_eq!(duration, 20);
    let (total, seq) = player.motion_segments(&mut host, 10, "movey", &["20", "(557 / 2)"], 2)?;
    assert_eq!(total, 557);
    assert_eq!(seq[0]["track"]["duration"], 557);
    assert!(
        player
            .motion(&mut host, 10, "movey", &["20", "-0.1"])
            .is_err()
    );
    assert_eq!(channels.len(), 3);
    assert!(channels[0]["track"]["to"].as_f64().unwrap() > 0.99);
    assert!(channels[1]["track"]["to"].as_f64().unwrap() < 0.01);
    assert!(
        player
            .motion(&mut host, 10, "hsl", &["0", "101", "50"])
            .is_err()
    );
    for i in 11..=19 {
        let (_, ops) = player.motion(&mut host, 42, "zoom2", &["25%", "100", &format!("a{i}")])?;
        assert_eq!(ops[0]["track"]["to"], 1.25);
        assert_eq!(ops[1]["track"]["to"], 0.75);
        let easing: crysirror_scene::layer::Easing =
            serde_json::from_value(ops[0]["track"]["easing"].clone())?;
        assert_eq!(easing.apply(0.), 0.);
        assert_eq!(easing.apply_f64(1.), 1.);
        if i == 12 {
            assert!(easing.apply(0.7) > 1.);
        }
    }
    player.execute(&mut host, "var passes = 2 |　")?;
    assert!(player.s.at.chain.is_none());
    player.execute(
        &mut host,
        "loop 2 x(passes) movex2 sprite, spr.* 10 50 a(4)",
    )?;
    let layers = host.batches.last().unwrap()["layers"].as_array().unwrap();
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0]["track"]["duration"], 100);
    let easing: crysirror_scene::layer::Easing =
        serde_json::from_value(layers[0]["track"]["easing"].clone())?;
    assert_eq!(easing.apply(0.5), 1.);
    assert_eq!(easing.apply(1.), 0.);
    host.now = 20;
    assert_eq!(player.tick(&mut host, held, 10)?, VmYield::WaitForInput);
    assert_eq!(player.s.vars["first"], expr::Value::Bool(true));
    assert_eq!(player.s.vars["second"], expr::Value::Bool(false));
    player.execute(&mut host, "文字窓 msg 0 0 2 200 70 default 16")?;
    player.execute(&mut host, "文字色 msg #3388FF")?;
    player.execute(&mut host, r#""Hello {{first}}"#)?;
    assert_eq!(
        player
            .s
            .evaluate(&mut host, id, None, r#"lvSize(lvText("msg"))"#)?,
        10
    );
    player.execute(&mut host, "名前変更 msg msg2")?;
    player.execute(&mut host, "文字消去 5")?;
    assert_eq!(player.s.letters.labels["msg2"].content, "Hello");
    player.execute(&mut host, "遅延消滅 msg2 0")?;
    assert!(player.s.letters.active.is_none());
    player.execute(&mut host, "コマンドマクロ finishAt 最終ジャンプ")?;
    player.execute(&mut host, "もし (first == 0) invalid")?;
    player.execute(&mut host, "違ってももし (first == 1) finishAt finish")?;
    assert_eq!(player.s.at.label.take().as_deref(), Some("finish"));
    player.execute(&mut host, "コマンドマクロ again finishAt")?;
    assert!(player.execute(&mut host, "もし true again finish").is_err());
    player.s.at.pc = 6;
    player.s.pictures.remove("sprite");
    player.s.tracks.remove(42);
    let index = host.batches.len();
    for stmt in [
        "個体 root 5 8 0",
        "方形画像登録 rect 16 20 #334455",
        "絵 box rect 1 2 3",
        "親子 root box",
        "色調 box #abcdef",
        "移動xyz box 100 30 200",
        "変化終了 box",
        "全変化完了",
        "ブレンドモード box BlendAdd",
    ] {
        player.execute(&mut host, stmt)?;
    }
    let mut scene = crysirror_scene::layer::LayerSystem::default();
    for batch in &host.batches[index..] {
        let commands: Vec<crysirror_scene::layer::LayerCommand> =
            serde_json::from_value(batch["layers"].clone())?;
        scene.apply_batch(id, &commands)?;
    }
    let b = scene.get(id, player.s.pictures["box"].id).unwrap();
    assert_eq!(b.parent, Some(player.s.pictures["root"].id));
    assert_eq!(b.rect, [100., 30., 16., 20.]);
    assert_eq!(b.transform.z, 200.);
    assert_eq!(b.order[0], 2);
    assert_eq!(
        player
            .s
            .evaluate(&mut host, id, None, r#"lvTextureW("rect")"#)?,
        16
    );
    player.execute(&mut host, "timer resume 5 continueRead")?;
    player.execute(&mut host, "wait")?;
    assert_eq!(player.tick(&mut host, held, 10)?, VmYield::WaitUntil(25));
    host.now = 25;
    assert_eq!(player.tick(&mut host, held, 10)?, VmYield::Halted);
    player.s.halted = false;
    player.s.at.pc = 0;
    let code = r#"var shared = 0
parallel_script current thread
wait
bookmark thread
var local = 1
var shared += local
script_fin
bookmark switch_idle
state root run
bookmark switch_run
var shared += 2
script_fin"#;
    player.script = Some(Arc::new(Script::parse(code.into(), None)?));
    for _ in 0..4 {
        assert_eq!(player.tick(&mut host, held, 10)?, VmYield::WaitForInput);
    }
    assert!(!player.s.vars.contains_key("local"));
    assert_eq!(player.s.vars["shared"], expr::Value::Num(1.));
    player.execute(&mut host, "stateLoop root current switch_ idle")?;
    assert_eq!(
        player
            .s
            .evaluate(&mut host, id, None, r#"lvHasState("root")"#)?,
        1
    );
    for _ in 0..2 {
        assert_eq!(player.tick(&mut host, held, 10)?, VmYield::WaitForInput);
    }
    assert_eq!(player.s.vars["shared"], expr::Value::Num(3.));
    assert_eq!(
        player
            .s
            .evaluate(&mut host, id, None, r#"lvState("root") == "run""#)?,
        1
    );
    let snap = player.snapshot()?;
    player.restore(&snap)?;
    assert!(player.s.parallel.active());
    Ok(())
}

#[test]
fn bookmark_parameters_preserve_lines_and_quoted_commands() -> Result<()> {
    let script = Script::parse(
        "bookmark show _speaker _text//comment\n{\nwait 12 | jump end\n}\nbookmark end".into(),
        None,
    )?;
    assert_eq!(script.parameters["show"], ["_speaker", "_text"]);
    assert_eq!(script.line(1), Some(""));
    assert_eq!(
        chain(script.line(2).unwrap()),
        Some(("wait 12", "jump end"))
    );
    assert_eq!(
        chain(r#"if (x || y) var q = "a|b" | wait"#),
        Some((r#"if (x || y) var q = "a|b""#, "wait"))
    );
    assert_eq!(
        statement(r#"var path = "https://a/b"// ignored"#),
        r#"var path = "https://a/b""#
    );
    Ok(())
}

#[test]
fn repeated_markers_allow_fallthrough_but_reject_ambiguous_jumps() -> Result<()> {
    let code = Script::parse(
        "bookmark a\nbookmark finish\nwait 0\nbookmark b\nbookmark finish\nwait 1".into(),
        None,
    )?;
    assert_eq!(code.line(code.bookmark("a")? + 1), Some("wait 0"));
    assert_eq!(code.line(code.bookmark("b")? + 1), Some("wait 1"));
    assert!(
        code.bookmark("finish")
            .unwrap_err()
            .to_string()
            .contains("ambiguous")
    );
    Ok(())
}
