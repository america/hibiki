// M17b 受け入れテスト
// hibiki に layer-shell / screencopy / text-input-v3 + input-method-v2 / XWayland を追加する。
//
// 工程 02 点検（inputs/audit.md）を反映した改訂版:
//   - `hibiki: layer-focus <namespace>` は「フォーカス遷移時のみ」出力する契約
//     （設計書 D6）になったため、テストは info 収集・エコー待ちの前に待つか、
//     エコーまでの行を収集して検査する（点検 1-1。エコーは必ずハンドラ実行の後に
//     出る既存契約 hibiki/wlr_glue.kz:1080-1081 なので layer-focus はエコーより前）。
//   - layer クライアントに overlay / bottom / background モードを追加し、
//     複数 exclusive の差し引き・最上位 EXCLUSIVE 選択・ミスヒットを固定する。
//   - ti クライアントを stdin 駆動にし、enable / update / disable の 3 相と
//     cause / content_type / preedit cursor 範囲・フォーカス移動時の leave を固定する。
//   - X11: xmessage から -timeout を外し、:N 形式・タイル位置・OR の非フォーカスを固定する。
//   - テスト 1 は layer-shell の version 4 を、テスト 7 は cinclude 3 個ちょうどと
//     コミット済み XML/ヘッダ（再生成一致・git 追跡）を検査する。
//
// このファイルが自分で作る入力はすべてテストの一時ディレクトリ内に置く
// （tests/m12_hibiki.rs:328-499 と同じ方針。hibiki/ には 1 バイトも置かない）:
//   1. hibiki 本体: build.sh 経由（KAZE_BIN=$CARGO_BIN_EXE_kaze、OnceLock で 1 回）
//   2. プロトコル XML 2 個（layer-shell / input-method-v2）: 環境に XML が無いため
//      このファイルに同梱した文字列定数から TempDir へ書き出し、
//      wayland-scanner client-header / private-code でクライアントコードを生成する。
//      両 XML とも設計時に実機で wire 互換性を確認済み:
//        - layer-shell: swayfx の生成物 /usr/src/debug/swayfx/build/protocols/
//          wlr-layer-shell-unstable-v1-protocol.c の wl_message テーブルと完全一致。
//        - input-method-v2: libwlroots-0.19 実物とのプローブで activate /
//          surrounding_text / done / preedit / commit / delete / grab_keyboard /
//          key(serial,time,key,state) の全経路が一致。
//          （wlroots 0.19 の keyboard grab イベントは先行 serial を持つ改訂版。
//          get_input_method は (seat, new_id) の順。）
//   3. C クライアント: registry ダンパ、layer-shell クライアント、text-input
//      クライアント（xdg + text-input-v3、XML は /usr/share のシステム実物）、
//      input-method モック、X11 override-redirect クライアント（Xlib）。
//   4. xmessage / grim は環境のものをそのまま使う（テーマが名指し）。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
static HIBIKI_BIN: OnceLock<PathBuf> = OnceLock::new();
static STAGE1_BIN: OnceLock<PathBuf> = OnceLock::new();

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kaze_m17b_test_{}_{}_{}",
            prefix,
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).expect("failed to create temp dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn kaze_bin() -> PathBuf {
    if let Ok(p) = std::env::var("KAZE_BIN") {
        return PathBuf::from(p);
    }
    let kaze_dir = std::env::var("KAZE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root().join("../Kaze"));
    kaze_dir.join("target/debug/kaze")
}

fn ensure_hibiki_built() -> &'static Path {
    HIBIKI_BIN
        .get_or_init(|| {
            let root = repo_root();
            let build_sh = root.join("hibiki/build.sh");
            assert!(
                build_sh.exists(),
                "hibiki/build.sh does not exist at {:?}",
                build_sh
            );
            let out = Command::new("bash")
                .arg(&build_sh)
                .current_dir(&root)
                .env("KAZE_BIN", kaze_bin())
                .output()
                .expect("failed to run hibiki/build.sh");
            assert!(
                out.status.success(),
                "hibiki/build.sh failed (status={:?})\nstdout:\n{}\nstderr:\n{}",
                out.status.code(),
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let bin = root.join("hibiki/hibiki");
            assert!(bin.exists(), "hibiki binary not produced at {:?}", bin);
            bin
        })
        .as_path()
}

fn send_sigterm(child: &Child) {
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(child.id().to_string())
        .status();
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("try_wait failed") {
            return status;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            panic!("process did not exit within {:?}", timeout);
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn spawn_line_reader<R: std::io::Read + Send + 'static>(reader: R) -> mpsc::Receiver<String> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let buf = BufReader::new(reader);
        for line in buf.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    rx
}

fn wait_for_line<F>(rx: &mpsc::Receiver<String>, timeout: Duration, mut pred: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            panic!(
                "timed out waiting for expected output; lines seen:\n{}",
                seen.join("\n")
            );
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => {
                if pred(&line) {
                    return line;
                }
                seen.push(line);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!(
                    "timed out waiting for expected output; lines seen:\n{}",
                    seen.join("\n")
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!(
                    "output stream closed before expected line; lines seen:\n{}",
                    seen.join("\n")
                );
            }
        }
    }
}

fn assert_no_line_for(rx: &mpsc::Receiver<String>, duration: Duration, label: &str) {
    let deadline = Instant::now() + duration;
    let mut unexpected = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => unexpected.push(line),
            Err(mpsc::RecvTimeoutError::Timeout) => break,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(
        unexpected.is_empty(),
        "expected {} to stay quiet for {:?}, but got:\n{}",
        label,
        duration,
        unexpected.join("\n")
    );
}

fn spawn_hibiki(
    rt: &Path,
    extra_envs: &[(&str, &str)],
) -> (Child, mpsc::Receiver<String>, String, String) {
    let bin = ensure_hibiki_built();
    let mut cmd = Command::new(bin);
    cmd.env("XDG_RUNTIME_DIR", rt)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }
    let mut wm = cmd.spawn().expect("spawn hibiki");
    let wm_rx = spawn_line_reader(wm.stdout.take().unwrap());
    let wl_line = wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("WAYLAND_DISPLAY=")
    });
    let wl_sock = wl_line
        .trim_start_matches("WAYLAND_DISPLAY=")
        .trim()
        .to_string();
    let ctl_line = wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("HIBIKI_CTL=")
    });
    let ctl_sock = ctl_line
        .trim_start_matches("HIBIKI_CTL=")
        .trim()
        .to_string();
    (wm, wm_rx, wl_sock, ctl_sock)
}

fn spawn_client(
    client_bin: &Path,
    rt: &Path,
    wl_sock: &str,
) -> (Child, mpsc::Receiver<String>) {
    let mut c = Command::new(client_bin)
        .env("XDG_RUNTIME_DIR", rt)
        .env("WAYLAND_DISPLAY", wl_sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wayland client");
    let rx = spawn_line_reader(c.stdout.take().unwrap());
    (c, rx)
}

fn build_ctl_client(dir: &Path) -> PathBuf {
    let ctl_c = dir.join("ctl_client.c");
    fs::write(
        &ctl_c,
        r#"
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: ctl_client <sock> <msg>\n");
        return 2;
    }
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    if (fd < 0) {
        perror("socket");
        return 1;
    }
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    size_t plen = strlen(argv[1]);
    if (plen + 1 > sizeof(addr.sun_path)) {
        fprintf(stderr, "path too long\n");
        close(fd);
        return 1;
    }
    memcpy(addr.sun_path, argv[1], plen + 1);
    socklen_t len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + plen + 1);
    if (connect(fd, (struct sockaddr *)&addr, len) < 0) {
        perror("connect");
        close(fd);
        return 1;
    }
    ssize_t sent = send(fd, argv[2], strlen(argv[2]), 0);
    if (sent < 0) {
        perror("send");
        close(fd);
        return 1;
    }
    close(fd);
    return 0;
}
"#,
    )
    .expect("write ctl_client.c");

    let ctl_bin = dir.join("ctl_client");
    let cc = Command::new("gcc")
        .arg(&ctl_c)
        .arg("-o")
        .arg(&ctl_bin)
        .output()
        .expect("compile ctl_client");
    assert!(
        cc.status.success(),
        "failed to compile ctl_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    ctl_bin
}

fn send_ctl(ctl_bin: &Path, ctl_sock: &str, msg: &str) {
    let out = Command::new(ctl_bin)
        .arg(ctl_sock)
        .arg(msg)
        .output()
        .expect("run ctl_client");
    assert!(
        out.status.success(),
        "ctl_client failed for {:?} (status={:?}):\n{}",
        msg,
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn send_ctl_and_wait(
    ctl_bin: &Path,
    ctl_sock: &str,
    wm_rx: &mpsc::Receiver<String>,
    msg: &str,
    expected_echo: &str,
) {
    send_ctl(ctl_bin, ctl_sock, msg);
    wait_for_line(wm_rx, Duration::from_secs(5), |l| l == expected_echo);
}

/// ctl コマンドを送り、エコー行までに届いたすべての行を返す。
/// 既存の ctl 実装はハンドラ（wm_handle_button 等）を実行してからエコーを
/// print する（hibiki/wlr_glue.kz:1080-1081）ため、ハンドラ内で出る
/// `hibiki: layer-focus` はエコーより前に必ず来る。点検 1-1 の読み捨て問題は
/// この順序を明示的に使う（エコー待ちで目的行を捨てない）ことで回避している。
fn send_ctl_collect(
    ctl_bin: &Path,
    ctl_sock: &str,
    wm_rx: &mpsc::Receiver<String>,
    msg: &str,
    expected_echo: &str,
) -> Vec<String> {
    send_ctl(ctl_bin, ctl_sock, msg);
    collect_until(wm_rx, Duration::from_secs(5), |l| l == expected_echo)
}

/// layer クライアントを mode + namespace 付きで起動する。
fn spawn_layer_client(
    bin: &Path,
    mode: &str,
    ns: &str,
    rt: &Path,
    wl_sock: &str,
) -> (Child, mpsc::Receiver<String>) {
    let mut c = Command::new(bin)
        .arg(mode)
        .arg(ns)
        .env("XDG_RUNTIME_DIR", rt)
        .env("WAYLAND_DISPLAY", wl_sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn layer client ({} {}): {}", mode, ns, e));
    let rx = spawn_line_reader(c.stdout.take().unwrap());
    (c, rx)
}

/// SIGTERM して終了コード 0 を待つ（layer クライアントの後始末。listener 解除
/// 忘れで SIGTERM 中に abort すればここで 0 以外が見える）。
fn term_and_expect_zero(child: &mut Child, label: &str) {
    send_sigterm(child);
    let status = wait_with_timeout(child, Duration::from_secs(5));
    assert_eq!(
        status.code(),
        Some(0),
        "{} did not exit 0 on SIGTERM (status={:?})",
        label,
        status.code()
    );
}

fn query_info(
    ctl_bin: &Path,
    ctl_sock: &str,
    wm_rx: &mpsc::Receiver<String>,
) -> Vec<String> {
    send_ctl(ctl_bin, ctl_sock, "info");
    collect_until(wm_rx, Duration::from_secs(5), |l| l == "hibiki: ctl info")
}

fn collect_until<F>(rx: &mpsc::Receiver<String>, timeout: Duration, mut stop: F) -> Vec<String>
where
    F: FnMut(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut lines = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            panic!(
                "timed out collecting output; lines seen:\n{}",
                lines.join("\n")
            );
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => {
                let done = stop(&line);
                lines.push(line);
                if done {
                    return lines;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                panic!(
                    "timed out collecting output; lines seen:\n{}",
                    lines.join("\n")
                );
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!(
                    "output stream closed while collecting; lines seen:\n{}",
                    lines.join("\n")
                );
            }
        }
    }
}

fn parse_map_id(line: &str) -> i64 {
    line.trim_start_matches("hibiki: map ")
        .trim()
        .parse::<i64>()
        .unwrap_or_else(|e| panic!("failed to parse view id from {:?}: {}", line, e))
}

fn find_view_line<'a>(info: &'a [String], id: i64) -> &'a str {
    let prefix = format!("hibiki: view {} ", id);
    info.iter()
        .find(|l| l.starts_with(&prefix))
        .map(|s| s.as_str())
        .unwrap_or_else(|| panic!("view {} not found in info:\n{}", id, info.join("\n")))
}

// ---- 同梱プロトコル XML（設計時に wire 検証済み。詳細はファイル頭のコメント） ----

const LAYER_SHELL_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<protocol name="wlr_layer_shell_unstable_v1">
  <copyright>
    Copyright 2017 Drew DeVault

    Permission is hereby granted, free of charge, to any person obtaining a
    copy of this software and associated documentation files (the "Software"),
    to deal in the Software without restriction, including without limitation
    the rights to use, copy, modify, merge, publish, distribute, sublicense,
    and/or sell copies of the Software, and to permit persons to whom the
    Software is furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice (including the next
    paragraph) shall be included in all copies or substantial portions of the
    Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
    THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
    FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
    DEALINGS IN THE SOFTWARE.
  </copyright>

  <interface name="zwlr_layer_shell_v1" version="4">
    <enum name="error">
      <entry name="role" value="0" summary="wl_surface has another role"/>
      <entry name="invalid_layer" value="1" summary="layer value is invalid"/>
      <entry name="already_constructed" value="2" summary="wl_surface has a buffer attached or committed"/>
    </enum>
    <enum name="layer">
      <entry name="background" value="0" summary="background layer"/>
      <entry name="bottom" value="1" summary="bottom layer"/>
      <entry name="top" value="2" summary="top layer"/>
      <entry name="overlay" value="3" summary="overlay layer"/>
    </enum>
    <request name="get_layer_surface">
      <arg name="id" type="new_id" interface="zwlr_layer_surface_v1"/>
      <arg name="surface" type="object" interface="wl_surface"/>
      <arg name="output" type="object" interface="wl_output" allow-null="true"/>
      <arg name="layer" type="uint" enum="layer"/>
      <arg name="namespace" type="string"/>
    </request>
    <request name="destroy" type="destructor" since="3"/>
  </interface>

  <interface name="zwlr_layer_surface_v1" version="4">
    <enum name="keyboard_interactivity">
      <entry name="none" value="0" summary="no keyboard focus is possible"/>
      <entry name="exclusive" value="1" summary="request exclusive keyboard focus"/>
      <entry name="on_demand" value="2" since="4" summary="request regular keyboard focus semantics"/>
    </enum>
    <enum name="error">
      <entry name="invalid_surface_state" value="0" summary="provided surface state is invalid"/>
      <entry name="invalid_size" value="1" summary="size is invalid"/>
      <entry name="invalid_anchor" value="2" summary="anchor bitfield is invalid"/>
      <entry name="invalid_keyboard_interactivity" value="3" summary="keyboard interactivity is invalid"/>
    </enum>
    <enum name="anchor">
      <entry name="top" value="1" summary="the top edge of the anchor rectangle"/>
      <entry name="bottom" value="2" summary="the bottom edge of the anchor rectangle"/>
      <entry name="left" value="4" summary="the left edge of the anchor rectangle"/>
      <entry name="right" value="8" summary="the right edge of the anchor rectangle"/>
    </enum>
    <event name="configure">
      <arg name="serial" type="uint" summary="serial of the configure event"/>
      <arg name="width" type="uint" summary="window width"/>
      <arg name="height" type="uint" summary="window height"/>
    </event>
    <event name="closed"/>
    <request name="set_size">
      <arg name="width" type="uint" summary="window width"/>
      <arg name="height" type="uint" summary="window height"/>
    </request>
    <request name="set_anchor">
      <arg name="anchor" type="uint" enum="anchor" summary="anchor bitfield"/>
    </request>
    <request name="set_exclusive_zone">
      <arg name="zone" type="int" summary="exclusive zone size"/>
    </request>
    <request name="set_margin">
      <arg name="top" type="int" summary="top margin"/>
      <arg name="right" type="int" summary="right margin"/>
      <arg name="bottom" type="int" summary="bottom margin"/>
      <arg name="left" type="int" summary="left margin"/>
    </request>
    <request name="set_keyboard_interactivity">
      <arg name="keyboard_interactivity" type="uint" enum="keyboard_interactivity" summary="keyboard interactivity mode"/>
    </request>
    <request name="get_popup">
      <arg name="popup" type="object" interface="xdg_popup"/>
    </request>
    <request name="ack_configure">
      <arg name="serial" type="uint" summary="serial of the configure event"/>
    </request>
    <request name="destroy" type="destructor"/>
    <request name="set_layer" since="2">
      <arg name="layer" type="uint" enum="zwlr_layer_shell_v1.layer"/>
    </request>
  </interface>
</protocol>
"#;

const INPUT_METHOD_V2_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<protocol name="input_method_unstable_v2">
  <copyright>
    Copyright 2008-2011 Kristian Hogsberg
    Copyright 2010-2011 Intel Corporation
    Copyright 2012-2013 Collabora, Ltd.
    Copyright 2012, 2013 Intel Corporation
    Copyright 2015, 2016 Jan Arne Petersen
    Copyright 2017, 2018 Red Hat, Inc.
    Copyright 2018       Purism SPC

    Permission is hereby granted, free of charge, to any person obtaining a
    copy of this software and associated documentation files (the "Software"),
    to deal in the Software without restriction, including without limitation
    the rights to use, copy, modify, merge, publish, distribute, sublicense,
    and/or sell copies of the Software, and to permit persons to whom the
    Software is furnished to do so, subject to the following conditions:

    The above copyright notice and this permission notice (including the next
    paragraph) shall be included in all copies or substantial portions of the
    Software.

    THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
    IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
    FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL
    THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
    LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
    FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
    DEALINGS IN THE SOFTWARE.
  </copyright>

  <interface name="zwp_input_method_v2" version="1">
    <enum name="error">
      <entry name="role" value="0" summary="surface already has a role"/>
    </enum>
    <event name="activate"/>
    <event name="deactivate"/>
    <event name="surrounding_text">
      <arg name="text" type="string" summary="text surrounding cursor"/>
      <arg name="cursor" type="uint" summary="cursor position"/>
      <arg name="anchor" type="uint" summary="anchor position"/>
    </event>
    <event name="text_change_cause">
      <arg name="cause" type="uint" summary="cause of the change"/>
    </event>
    <event name="content_type">
      <arg name="hint" type="uint" summary="content hint"/>
      <arg name="purpose" type="uint" summary="content purpose"/>
    </event>
    <!-- event 要素への summary 属性は wayland.dtd が許さない
         （/usr/share/wayland-protocols 配下の実物 XML も持たない）ため
         説明は description 子要素へ書く。DTD 検証が警告無しで通る。 -->
    <event name="done">
      <description summary="state update completed"/>
    </event>
    <event name="unavailable">
      <description summary="input method is unavailable"/>
    </event>
    <request name="commit_string">
      <arg name="text" type="string" summary="text to commit"/>
    </request>
    <request name="set_preedit_string">
      <arg name="text" type="string" summary="pre-edit text"/>
      <arg name="cursor_begin" type="int" summary="cursor position begin"/>
      <arg name="cursor_end" type="int" summary="cursor position end"/>
    </request>
    <request name="delete_surrounding_text">
      <arg name="before_length" type="uint" summary="length before cursor"/>
      <arg name="after_length" type="uint" summary="length after cursor"/>
    </request>
    <request name="commit">
      <arg name="serial" type="uint" summary="serial of the text input state"/>
    </request>
    <request name="get_input_popup_surface">
      <arg name="id" type="new_id" interface="zwp_input_popup_surface_v2"/>
      <arg name="surface" type="object" interface="wl_surface"/>
    </request>
    <request name="grab_keyboard">
      <arg name="keyboard" type="new_id" interface="zwp_input_method_keyboard_grab_v2"/>
    </request>
    <request name="destroy" type="destructor"/>
  </interface>
  <interface name="zwp_input_popup_surface_v2" version="1">
    <request name="destroy" type="destructor"/>
    <event name="text_input_rectangle">
      <arg name="x" type="int" summary="x position"/>
      <arg name="y" type="int" summary="y position"/>
      <arg name="width" type="int" summary="width"/>
      <arg name="height" type="int" summary="height"/>
    </event>
  </interface>

  <interface name="zwp_input_method_keyboard_grab_v2" version="1">
    <request name="release" type="destructor"/>
    <event name="keymap">
      <arg name="format" type="uint" summary="keymap format"/>
      <arg name="fd" type="fd" summary="keymap file descriptor"/>
      <arg name="size" type="uint" summary="keymap size"/>
    </event>
    <event name="key">
      <arg name="serial" type="uint" summary="serial of the state applied by the client"/>
      <arg name="time" type="uint" summary="timestamp with millisecond granularity"/>
      <arg name="key" type="uint" summary="key that produced the event"/>
      <arg name="state" type="uint" summary="physical state of the key"/>
    </event>
    <event name="modifiers">
      <arg name="serial" type="uint" summary="serial of the state applied by the client"/>
      <arg name="depressed" type="uint" summary="depressed modifiers"/>
      <arg name="latched" type="uint" summary="latched modifiers"/>
      <arg name="locked" type="uint" summary="locked modifiers"/>
      <arg name="group" type="uint" summary="keyboard layout group"/>
    </event>
    <event name="repeat_info">
      <arg name="rate" type="int" summary="rate of repeating keys in characters per second"/>
      <arg name="delay" type="int" summary="delay in milliseconds"/>
    </event>
  </interface>

  <interface name="zwp_input_method_manager_v2" version="1">
    <request name="get_input_method">
      <arg name="seat" type="object" interface="wl_seat"/>
      <arg name="input_method" type="new_id" interface="zwp_input_method_v2"/>
    </request>
    <request name="destroy" type="destructor"/>
  </interface>
</protocol>
"#;

// ---- C クライアントのビルドヘルパ ----

fn write_file(path: &Path, content: &str) {
    fs::write(path, content).unwrap_or_else(|e| panic!("write {:?}: {}", path, e));
}

fn run_wayland_scanner(kind: &str, xml: &Path, out: &Path) {
    let s = Command::new("wayland-scanner")
        .arg(kind)
        .arg(xml)
        .arg(out)
        .output()
        .unwrap_or_else(|e| panic!("run wayland-scanner {}: {}", kind, e));
    assert!(
        s.status.success(),
        "wayland-scanner {} {:?} failed:\n{}",
        kind,
        xml,
        String::from_utf8_lossy(&s.stderr)
    );
}

/// registry を列挙して `global <interface> <version>` を 1 行ずつ出すだけのクライアント。
fn build_registry_dumper(dir: &Path) -> PathBuf {
    let c = dir.join("registry_dumper.c");
    write_file(
        &c,
        r#"
#include <stdio.h>
#include <string.h>
#include <wayland-client.h>

static void global(void *data, struct wl_registry *r, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data;
    (void)name;
    printf("global %s %u\n", interface, version);
    fflush(stdout);
}

static void global_remove(void *data, struct wl_registry *r, uint32_t name) {
    (void)data; (void)r; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = global,
    .global_remove = global_remove,
};

int main(void) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "registry_dumper: connect failed\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    );
    let bin = dir.join("registry_dumper");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile registry_dumper");
    assert!(
        cc.status.success(),
        "failed to compile registry_dumper:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

/// layer-shell クライアント。usage: layer_client <mode> <namespace>
/// exclusive : top 層・anchor 上左右・exclusive_zone 100・高さ 100・KEYBOARD_INTERACTIVITY_EXCLUSIVE
/// overlay   : overlay 層・anchor 上左右・zone 80・高さ 80・EXCLUSIVE（最上位選択の検証用）
/// bottom    : bottom 層・anchor 下左右・zone 50・高さ 50・interactivity 無し
/// background: background 層・anchor 全辺・zone 0・サイズ 0x0・interactivity 無し
/// ondemand  : bottom 層・anchor 下左右・zone 0・高さ 50・KEYBOARD_INTERACTIVITY_ON_DEMAND
fn build_layer_client(dir: &Path) -> PathBuf {
    let xml = dir.join("wlr-layer-shell-unstable-v1.xml");
    write_file(&xml, LAYER_SHELL_XML);
    let hdr = dir.join("wlr-layer-shell-unstable-v1-client-protocol.h");
    let code = dir.join("wlr-layer-shell-unstable-v1-protocol.c");
    run_wayland_scanner("client-header", &xml, &hdr);
    run_wayland_scanner("private-code", &xml, &code);
    // 生成コードは get_popup の引数型として xdg_popup_interface を extern 参照する
    // （LAYER_SHELL_XML が実物とバイト互換なので get_popup は外せない）。
    // リンクを通すため xdg-shell のクライアントコードも生成して一緒にリンクする。
    let xdg_xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let xdg_code = dir.join("xdg-shell-protocol.c");
    run_wayland_scanner("private-code", Path::new(xdg_xml), &xdg_code);

    let c = dir.join("layer_client.c");
    write_file(
        &c,
        r#"
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "wlr-layer-shell-unstable-v1-client-protocol.h"

static struct wl_compositor *compositor = NULL;
static struct wl_shm *shm = NULL;
static struct zwlr_layer_shell_v1 *shell = NULL;
static struct wl_surface *surface = NULL;
static struct zwlr_layer_surface_v1 *layer = NULL;
static volatile sig_atomic_t running = 1;

static void on_sigterm(int sig) {
    (void)sig;
    running = 0;
}

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *interface, uint32_t version) {
    (void)data;
    if (strcmp(interface, "wl_compositor") == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, 4);
    } else if (strcmp(interface, "wl_shm") == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, "zwlr_layer_shell_v1") == 0) {
        uint32_t v = version > 4 ? 4 : version;
        shell = wl_registry_bind(reg, name, &zwlr_layer_shell_v1_interface, v);
    }
}

static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static void layer_configure(void *data, struct zwlr_layer_surface_v1 *l,
                            uint32_t serial, uint32_t width, uint32_t height) {
    (void)data;
    zwlr_layer_surface_v1_ack_configure(l, serial);
    int fd = memfd_create("m17b-layer", 0);
    if (fd < 0) {
        return;
    }
    int stride = (int)width * 4;
    int size = stride * (int)height;
    if (ftruncate(fd, size) != 0) {
        close(fd);
        return;
    }
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    struct wl_buffer *buffer =
        wl_shm_pool_create_buffer(pool, 0, (int32_t)width, (int32_t)height,
                                  stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);
    wl_surface_attach(surface, buffer, 0, 0);
    wl_surface_commit(surface);
    printf("layer-configure %u %u\n", width, height);
    fflush(stdout);
}

static void layer_closed(void *data, struct zwlr_layer_surface_v1 *l) {
    (void)data;
    zwlr_layer_surface_v1_destroy(l);
    running = 0;
}

static const struct zwlr_layer_surface_v1_listener layer_listener = {
    .configure = layer_configure,
    .closed = layer_closed,
};

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: layer_client <exclusive|overlay|bottom|background|ondemand> <namespace>\n");
        return 2;
    }
    int mode; /* 0=top-exclusive 1=overlay 2=bottom 3=background 4=ondemand */
    if (strcmp(argv[1], "exclusive") == 0) {
        mode = 0;
    } else if (strcmp(argv[1], "overlay") == 0) {
        mode = 1;
    } else if (strcmp(argv[1], "bottom") == 0) {
        mode = 2;
    } else if (strcmp(argv[1], "background") == 0) {
        mode = 3;
    } else if (strcmp(argv[1], "ondemand") == 0) {
        mode = 4;
    } else {
        fprintf(stderr, "layer_client: unknown mode %s\n", argv[1]);
        return 2;
    }
    signal(SIGTERM, on_sigterm);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "layer_client: connect failed\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !shell) {
        fprintf(stderr, "layer_client: missing globals\n");
        return 2;
    }

    surface = wl_compositor_create_surface(compositor);
    uint32_t layer_enum =
        (mode == 1) ? ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY
        : (mode == 2 || mode == 4) ? ZWLR_LAYER_SHELL_V1_LAYER_BOTTOM
        : (mode == 3) ? ZWLR_LAYER_SHELL_V1_LAYER_BACKGROUND
        : ZWLR_LAYER_SHELL_V1_LAYER_TOP;
    layer = zwlr_layer_shell_v1_get_layer_surface(shell, surface, NULL,
                                                  layer_enum, argv[2]);
    zwlr_layer_surface_v1_add_listener(layer, &layer_listener, NULL);
    if (mode == 4) {
        zwlr_layer_surface_v1_set_anchor(layer,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(layer, 0);
        zwlr_layer_surface_v1_set_keyboard_interactivity(
            layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_ON_DEMAND);
        zwlr_layer_surface_v1_set_size(layer, 0, 50);
    } else if (mode == 1) {
        zwlr_layer_surface_v1_set_anchor(layer,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(layer, 80);
        zwlr_layer_surface_v1_set_keyboard_interactivity(
            layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_EXCLUSIVE);
        zwlr_layer_surface_v1_set_size(layer, 0, 80);
    } else if (mode == 2) {
        zwlr_layer_surface_v1_set_anchor(layer,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(layer, 50);
        zwlr_layer_surface_v1_set_size(layer, 0, 50);
    } else if (mode == 3) {
        zwlr_layer_surface_v1_set_anchor(layer,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(layer, 0);
        zwlr_layer_surface_v1_set_size(layer, 0, 0);
    } else {
        zwlr_layer_surface_v1_set_anchor(layer,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT
            | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(layer, 100);
        zwlr_layer_surface_v1_set_keyboard_interactivity(
            layer, ZWLR_LAYER_SURFACE_V1_KEYBOARD_INTERACTIVITY_EXCLUSIVE);
        zwlr_layer_surface_v1_set_size(layer, 0, 100);
    }
    wl_surface_commit(surface);

    while (running && wl_display_dispatch(dpy) != -1) {
        /* SIGTERM か closed まで回す */
    }
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    );

    let bin = dir.join("layer_client");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg(&code)
        .arg(&xdg_code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile layer_client");
    assert!(
        cc.status.success(),
        "failed to compile layer_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

/// xdg toplevel を 1 枚 map しつつ zwp_text_input_v3 を作るクライアント。
/// stdin から "enable" / "update" / "disable" の 3 相を受け取る:
///   enable  → enable + set_surrounding_text(abc,1,2) + set_text_change_cause(OTHER)
///             + set_content_type(LOWERCASE, DIGITS) + commit
///   update  → set_surrounding_text(xyz,3,4) + commit（commit 単独の中継検証用）
///   disable → disable + commit
/// 中継されてくる preedit（cursor 範囲込み）/ commit_string /
/// delete_surrounding_text / done / leave を印字する。
fn build_text_input_client(dir: &Path) -> PathBuf {
    let xdg_xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let ti_xml = "/usr/share/wayland-protocols/unstable/text-input/text-input-unstable-v3.xml";
    let xdg_hdr = dir.join("xdg-shell-client-protocol.h");
    let xdg_code = dir.join("xdg-shell-protocol.c");
    let ti_hdr = dir.join("text-input-unstable-v3-client-protocol.h");
    let ti_code = dir.join("text-input-unstable-v3-protocol.c");
    run_wayland_scanner("client-header", Path::new(xdg_xml), &xdg_hdr);
    run_wayland_scanner("private-code", Path::new(xdg_xml), &xdg_code);
    run_wayland_scanner("client-header", Path::new(ti_xml), &ti_hdr);
    run_wayland_scanner("private-code", Path::new(ti_xml), &ti_code);

    let c = dir.join("text_input_client.c");
    write_file(
        &c,
        r#"
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"
#include "text-input-unstable-v3-client-protocol.h"

static struct wl_compositor *compositor = NULL;
static struct wl_shm *shm = NULL;
static struct xdg_wm_base *wm_base = NULL;
static struct wl_seat *seat = NULL;
static struct zwp_text_input_manager_v3 *tim = NULL;
static struct wl_surface *surface = NULL;
static struct wl_buffer *buffer = NULL;
static struct zwp_text_input_v3 *ti = NULL;
static int configured = 0;
static volatile sig_atomic_t running = 1;

static void on_sigterm(int sig) {
    (void)sig;
    running = 0;
}

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *interface, uint32_t version) {
    (void)data;
    if (strcmp(interface, "wl_compositor") == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, 4);
    } else if (strcmp(interface, "wl_shm") == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, xdg_wm_base_interface.name) == 0) {
        wm_base = wl_registry_bind(reg, name, &xdg_wm_base_interface, 1);
    } else if (strcmp(interface, "wl_seat") == 0) {
        uint32_t v = version > 4 ? 4 : version;
        seat = wl_registry_bind(reg, name, &wl_seat_interface, v);
    } else if (strcmp(interface, zwp_text_input_manager_v3_interface.name) == 0) {
        uint32_t v = version > 1 ? 1 : version;
        tim = wl_registry_bind(reg, name, &zwp_text_input_manager_v3_interface, v);
    }
}

static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static void wm_base_ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = {
    .ping = wm_base_ping,
};

static int last_w = 0;
static int last_h = 0;

static void toplevel_configure(void *data, struct xdg_toplevel *tl,
                               int32_t w, int32_t h, struct wl_array *states) {
    (void)data; (void)tl; (void)states;
    last_w = w;
    last_h = h;
}

static void toplevel_close(void *data, struct xdg_toplevel *tl) {
    (void)data; (void)tl;
    running = 0;
}

static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure,
    .close = toplevel_close,
};

static void xdg_surface_configure(void *data, struct xdg_surface *xs, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    if (!configured) {
        wl_surface_attach(surface, buffer, 0, 0);
        configured = 1;
    }
    wl_surface_commit(surface);
    printf("configured %d %d\n", last_w, last_h);
    fflush(stdout);
}

static const struct xdg_surface_listener xdg_surface_listener = {
    .configure = xdg_surface_configure,
};

static void ti_enter(void *data, struct zwp_text_input_v3 *t, struct wl_surface *s) {
    (void)data; (void)s; (void)t;
    printf("ti-enter\n");
    fflush(stdout);
}

static void ti_leave(void *data, struct zwp_text_input_v3 *t, struct wl_surface *s) {
    (void)data; (void)t; (void)s;
    printf("ti-leave\n");
    fflush(stdout);
}

static void ti_preedit(void *data, struct zwp_text_input_v3 *t, const char *text,
                       int32_t begin, int32_t end) {
    (void)data; (void)t;
    printf("preedit %s %d %d\n", text ? text : "(null)", begin, end);
    fflush(stdout);
}

static void ti_commit_string(void *data, struct zwp_text_input_v3 *t, const char *text) {
    (void)data; (void)t;
    printf("commit %s\n", text ? text : "(null)");
    fflush(stdout);
}

static void ti_delete(void *data, struct zwp_text_input_v3 *t,
                      uint32_t before, uint32_t after) {
    (void)data; (void)t;
    printf("delete %u %u\n", before, after);
    fflush(stdout);
}

static void ti_done(void *data, struct zwp_text_input_v3 *t, uint32_t serial) {
    (void)data; (void)serial;
    printf("ti-relay-done\n");
    fflush(stdout);
}

static void ti_action(void *data, struct zwp_text_input_v3 *t,
                      uint32_t action, uint32_t serial) {
    (void)data; (void)t; (void)action; (void)serial;
}

static void ti_language(void *data, struct zwp_text_input_v3 *t, const char *language) {
    (void)data; (void)t; (void)language;
}

static void ti_preedit_hint(void *data, struct zwp_text_input_v3 *t,
                           uint32_t start, uint32_t end, uint32_t hint) {
    (void)data; (void)t; (void)start; (void)end; (void)hint;
}

static const struct zwp_text_input_v3_listener ti_listener = {
    .enter = ti_enter,
    .leave = ti_leave,
    .preedit_string = ti_preedit,
    .commit_string = ti_commit_string,
    .delete_surrounding_text = ti_delete,
    .done = ti_done,
    .action = ti_action,
    .language = ti_language,
    .preedit_hint = ti_preedit_hint,
};

int main(void) {
    signal(SIGTERM, on_sigterm);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "text_input_client: connect failed\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !wm_base || !seat || !tim) {
        fprintf(stderr, "text_input_client: missing globals\n");
        return 2;
    }
    xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);

    int fd = memfd_create("m17b-ti-buf", 0);
    int w = 64, h = 64, stride = w * 4, size = stride * h;
    if (ftruncate(fd, size) != 0) return 3;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);

    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xs, &xdg_surface_listener, NULL);
    struct xdg_toplevel *tl = xdg_surface_get_toplevel(xs);
    xdg_toplevel_add_listener(tl, &toplevel_listener, NULL);
    xdg_toplevel_set_title(tl, "m17b-text-input");

    ti = zwp_text_input_manager_v3_get_text_input(tim, seat);
    zwp_text_input_v3_add_listener(ti, &ti_listener, NULL);

    wl_surface_commit(surface);

    /* stdin（enable / update / disable の 3 相）と wayland イベントを
       両方待つ標準的なクライアントループ。 */
    int stdin_done = 0;
    while (running) {
        while (wl_display_prepare_read(dpy) != 0) {
            if (wl_display_dispatch_pending(dpy) == -1) {
                running = 0;
                break;
            }
        }
        if (!running) {
            break;
        }
        if (wl_display_flush(dpy) == -1 && errno != EAGAIN) {
            break;
        }
        struct pollfd pfd[2];
        pfd[0].fd = wl_display_get_fd(dpy);
        pfd[0].events = POLLIN;
        pfd[0].revents = 0;
        pfd[1].fd = STDIN_FILENO;
        pfd[1].events = stdin_done ? 0 : POLLIN;
        pfd[1].revents = 0;
        int n = poll(pfd, 2, -1);
        if (n < 0) {
            wl_display_cancel_read(dpy);
            if (errno == EINTR) {
                continue;
            }
            break;
        }
        if (!stdin_done && (pfd[1].revents & (POLLIN | POLLHUP))) {
            char line[64];
            if (fgets(line, sizeof(line), stdin) == NULL) {
                stdin_done = 1;
            } else if (strncmp(line, "enable", 6) == 0) {
                zwp_text_input_v3_enable(ti);
                zwp_text_input_v3_set_surrounding_text(ti, "abc", 1, 2);
                zwp_text_input_v3_set_text_change_cause(
                    ti, ZWP_TEXT_INPUT_V3_CHANGE_CAUSE_OTHER);
                zwp_text_input_v3_set_content_type(
                    ti, ZWP_TEXT_INPUT_V3_CONTENT_HINT_LOWERCASE,
                    ZWP_TEXT_INPUT_V3_CONTENT_PURPOSE_DIGITS);
                zwp_text_input_v3_commit(ti);
                printf("ti-ready\n");
                fflush(stdout);
            } else if (strncmp(line, "update", 6) == 0) {
                zwp_text_input_v3_set_surrounding_text(ti, "xyz", 3, 4);
                zwp_text_input_v3_commit(ti);
            } else if (strncmp(line, "disable", 7) == 0) {
                zwp_text_input_v3_disable(ti);
                zwp_text_input_v3_commit(ti);
                printf("ti-disabled\n");
                fflush(stdout);
            }
        }
        if (pfd[0].revents & POLLIN) {
            wl_display_read_events(dpy);
        } else {
            wl_display_cancel_read(dpy);
        }
        if (wl_display_dispatch_pending(dpy) == -1) {
            break;
        }
    }
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    );

    let bin = dir.join("text_input_client");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg(&xdg_code)
        .arg(&ti_code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile text_input_client");
    assert!(
        cc.status.success(),
        "failed to compile text_input_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

/// input-method-v2 のモッククライアント。activate/done を受け取ったら
/// preedit + commit_string + delete_surrounding_text + commit + grab_keyboard を送り、
/// deactivate → grab key release の順で終了する。
fn build_input_method_client(dir: &Path) -> PathBuf {
    let xml = dir.join("input-method-unstable-v2.xml");
    write_file(&xml, INPUT_METHOD_V2_XML);
    let hdr = dir.join("input-method-unstable-v2-client-protocol.h");
    let code = dir.join("input-method-unstable-v2-protocol.c");
    run_wayland_scanner("client-header", &xml, &hdr);
    run_wayland_scanner("private-code", &xml, &code);

    let c = dir.join("input_method_client.c");
    write_file(
        &c,
        r#"
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <wayland-client.h>
#include "input-method-unstable-v2-client-protocol.h"

static struct wl_seat *seat = NULL;
static struct zwp_input_method_manager_v2 *imm = NULL;
static struct zwp_input_method_v2 *im = NULL;
static struct zwp_input_method_keyboard_grab_v2 *grab = NULL;
static int sent = 0;
static int saw_deactivate = 0;
static int saw_release = 0;
static volatile sig_atomic_t running = 1;

static void on_sigterm(int sig) {
    (void)sig;
    running = 0;
}

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *interface, uint32_t version) {
    (void)data;
    if (strcmp(interface, "wl_seat") == 0) {
        uint32_t v = version > 4 ? 4 : version;
        seat = wl_registry_bind(reg, name, &wl_seat_interface, v);
    } else if (strcmp(interface, zwp_input_method_manager_v2_interface.name) == 0) {
        imm = wl_registry_bind(reg, name, &zwp_input_method_manager_v2_interface, 1);
    }
}

static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static void grab_keymap(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
                        uint32_t format, int32_t fd, uint32_t size) {
    (void)data; (void)g; (void)format; (void)size;
    if (fd >= 0) {
        close(fd);
    }
}

static void grab_key(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
                     uint32_t serial, uint32_t time, uint32_t key, uint32_t state) {
    (void)data; (void)g; (void)serial; (void)time;
    printf("grabkey %u %u\n", key, state);
    fflush(stdout);
    if (state == 0) {
        saw_release = 1;
        running = 0;
    }
}

static void grab_modifiers(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
                           uint32_t serial, uint32_t a, uint32_t b, uint32_t c,
                           uint32_t e) {
    (void)data; (void)g; (void)serial; (void)a; (void)b; (void)c; (void)e;
}

static void grab_repeat(void *data, struct zwp_input_method_keyboard_grab_v2 *g,
                        int32_t rate, int32_t delay) {
    (void)data; (void)g; (void)rate; (void)delay;
}

static const struct zwp_input_method_keyboard_grab_v2_listener grab_listener = {
    .keymap = grab_keymap,
    .key = grab_key,
    .modifiers = grab_modifiers,
    .repeat_info = grab_repeat,
};

static void im_activate(void *data, struct zwp_input_method_v2 *m) {
    (void)data; (void)m;
    printf("im-activate\n");
    fflush(stdout);
}

static void im_deactivate(void *data, struct zwp_input_method_v2 *m) {
    (void)data; (void)m;
    printf("im-deactivate\n");
    fflush(stdout);
    saw_deactivate = 1;
}

static void im_surrounding(void *data, struct zwp_input_method_v2 *m,
                          const char *text, uint32_t cursor, uint32_t anchor) {
    (void)data; (void)m;
    printf("im-surrounding %s %u %u\n", text ? text : "(null)", cursor, anchor);
    fflush(stdout);
}

static void im_cause(void *data, struct zwp_input_method_v2 *m, uint32_t cause) {
    (void)data; (void)m;
    printf("im-cause %u\n", cause);
    fflush(stdout);
}

static void im_content(void *data, struct zwp_input_method_v2 *m,
                       uint32_t hint, uint32_t purpose) {
    (void)data; (void)m;
    printf("im-content %u %u\n", hint, purpose);
    fflush(stdout);
}

static void im_done(void *data, struct zwp_input_method_v2 *m) {
    (void)data;
    printf("im-done\n");
    fflush(stdout);
    if (!sent) {
        sent = 1;
        zwp_input_method_v2_set_preedit_string(m, "yubi", 0, 4);
        zwp_input_method_v2_commit_string(m, "m17b");
        zwp_input_method_v2_delete_surrounding_text(m, 1, 2);
        grab = zwp_input_method_v2_grab_keyboard(m);
        zwp_input_method_keyboard_grab_v2_add_listener(grab, &grab_listener, NULL);
        zwp_input_method_v2_commit(m, 1);
    }
}

static void im_unavailable(void *data, struct zwp_input_method_v2 *m) {
    (void)data; (void)m;
    printf("im-unavailable\n");
    fflush(stdout);
}

static const struct zwp_input_method_v2_listener im_listener = {
    .activate = im_activate,
    .deactivate = im_deactivate,
    .surrounding_text = im_surrounding,
    .text_change_cause = im_cause,
    .content_type = im_content,
    .done = im_done,
    .unavailable = im_unavailable,
};

int main(void) {
    signal(SIGTERM, on_sigterm);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "input_method_client: connect failed\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!seat || !imm) {
        fprintf(stderr, "input_method_client: missing globals\n");
        return 2;
    }

    im = zwp_input_method_manager_v2_get_input_method(imm, seat);
    zwp_input_method_v2_add_listener(im, &im_listener, NULL);
    wl_display_roundtrip(dpy);

    while (running && wl_display_dispatch(dpy) != -1) {
        /* activate → done → (commit 送信) → deactivate → grabkey release を待つ */
    }
    if (grab != NULL) {
        zwp_input_method_keyboard_grab_v2_release(grab);
    }
    if (im != NULL) {
        zwp_input_method_v2_destroy(im);
    }
    wl_display_disconnect(dpy);
    if (!saw_deactivate || !saw_release) {
        fprintf(stderr, "input_method_client: incomplete (deactivate=%d release=%d)\n",
                saw_deactivate, saw_release);
        return 3;
    }
    return 0;
}
"#,
    );

    let bin = dir.join("input_method_client");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg(&code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile input_method_client");
    assert!(
        cc.status.success(),
        "failed to compile input_method_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

/// X11 override-redirect ウィンドウを描画ループ付きで表示するクライアント。
fn build_x11_override_redirect_client(dir: &Path) -> PathBuf {
    let c = dir.join("x11_or_client.c");
    write_file(
        &c,
        r#"
#include <stdio.h>
#include <unistd.h>
#include <X11/Xlib.h>

int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) {
        fprintf(stderr, "x11_or_client: cannot open display\n");
        return 1;
    }
    Window root = DefaultRootWindow(d);
    Window w = XCreateSimpleWindow(d, root, 200, 200, 120, 80, 1,
                                   BlackPixel(d, DefaultScreen(d)),
                                   WhitePixel(d, DefaultScreen(d)));
    XSetWindowAttributes attrs;
    attrs.override_redirect = True;
    XChangeWindowAttributes(d, w, CWOverrideRedirect, &attrs);
    XMapWindow(d, w);
    for (int i = 0; i < 30; i++) {
        XClearWindow(d, w);
        XFlush(d);
        usleep(100000);
    }
    XDestroyWindow(d, w);
    XCloseDisplay(d);
    return 0;
}
"#,
    );
    let bin = dir.join("x11_or_client");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg("-lX11")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile x11_or_client");
    assert!(
        cc.status.success(),
        "failed to compile x11_or_client (Xlib dev headers present?):\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

/// 既存テストと同じ xdg-shell クライアント（tests/m12_hibiki.rs の client.c と同一動作）。
fn build_xdg_client(dir: &Path) -> PathBuf {
    let xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let hdr = dir.join("xdg-shell-client-protocol.h");
    let code = dir.join("xdg-shell-protocol.c");
    run_wayland_scanner("client-header", Path::new(xml), &hdr);
    run_wayland_scanner("private-code", Path::new(xml), &code);

    let c = dir.join("xdg_client.c");
    write_file(
        &c,
        r#"
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "xdg-shell-client-protocol.h"

static struct wl_compositor *compositor = NULL;
static struct wl_shm *shm = NULL;
static struct xdg_wm_base *wm_base = NULL;
static struct wl_surface *surface = NULL;
static struct wl_buffer *buffer = NULL;
static int configured = 0;
static volatile sig_atomic_t running = 1;

static void on_sigterm(int sig) {
    (void)sig;
    running = 0;
}

static void xdg_wm_base_ping(void *data, struct xdg_wm_base *base, uint32_t serial) {
    (void)data;
    xdg_wm_base_pong(base, serial);
}

static const struct xdg_wm_base_listener wm_base_listener = {
    .ping = xdg_wm_base_ping,
};

static void registry_global(void *data, struct wl_registry *reg, uint32_t name,
                            const char *interface, uint32_t version) {
    (void)data;
    (void)version;
    if (strcmp(interface, wl_compositor_interface.name) == 0) {
        compositor = wl_registry_bind(reg, name, &wl_compositor_interface, 4);
    } else if (strcmp(interface, wl_shm_interface.name) == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(interface, xdg_wm_base_interface.name) == 0) {
        wm_base = wl_registry_bind(reg, name, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(wm_base, &wm_base_listener, NULL);
    }
}

static void registry_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}

static const struct wl_registry_listener reg_listener = {
    .global = registry_global,
    .global_remove = registry_remove,
};

static int last_w = 0;
static int last_h = 0;

static void toplevel_configure(void *data, struct xdg_toplevel *tl,
                               int32_t w, int32_t h, struct wl_array *states) {
    (void)data; (void)tl; (void)states;
    last_w = w;
    last_h = h;
}

static void toplevel_close(void *data, struct xdg_toplevel *tl) {
    (void)data; (void)tl;
    running = 0;
}

static const struct xdg_toplevel_listener toplevel_listener = {
    .configure = toplevel_configure,
    .close = toplevel_close,
};

static void xdg_surface_configure(void *data, struct xdg_surface *xs, uint32_t serial) {
    (void)data;
    xdg_surface_ack_configure(xs, serial);
    if (!configured) {
        wl_surface_attach(surface, buffer, 0, 0);
        configured = 1;
    }
    wl_surface_commit(surface);
    printf("configured %d %d\n", last_w, last_h);
    fflush(stdout);
}

static const struct xdg_surface_listener xdg_surface_listener = {
    .configure = xdg_surface_configure,
};

int main(void) {
    signal(SIGTERM, on_sigterm);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) {
        fprintf(stderr, "wl_display_connect failed\n");
        return 1;
    }
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !wm_base) {
        fprintf(stderr, "missing wayland globals\n");
        return 2;
    }

    int fd = memfd_create("kaze-test-buf", 0);
    int w = 64, h = 64, stride = w * 4, size = stride * h;
    if (ftruncate(fd, size) != 0) return 3;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);

    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xs, &xdg_surface_listener, NULL);
    struct xdg_toplevel *tl = xdg_surface_get_toplevel(xs);
    xdg_toplevel_add_listener(tl, &toplevel_listener, NULL);
    xdg_toplevel_set_title(tl, "test-client");
    wl_surface_commit(surface);

    while (running && wl_display_dispatch(dpy) != -1) {
        /* wait for configure events or SIGTERM */
    }
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    );

    let bin = dir.join("test_wl_client");
    let cc = Command::new("gcc")
        .arg(&c)
        .arg(&code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile xdg_client");
    assert!(
        cc.status.success(),
        "failed to compile xdg_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    bin
}

// ---- m16d と同じ gcc オラクル（hibiki/layer_shell.kz の cinclude / c_* 検査） ----

const MEMORY_LIMIT_KB: u64 = 2_097_152;
const TIME_LIMIT_SECS: f64 = 30.0;

fn runtime_c_path() -> PathBuf {
    repo_root().join("src").join("runtime.c")
}

fn build_stage1() -> &'static Path {
    STAGE1_BIN
        .get_or_init(|| {
            let kaze_dir = std::env::var("KAZE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|_| repo_root().join("../Kaze"));
            let entry = kaze_dir.join("selfhost").join("main.kz");
            let stage1 =
                std::env::temp_dir().join(format!("kaze_m17b_stage1_{}", std::process::id()));
            let out = Command::new(kaze_bin())
                .arg(&entry)
                .arg("-o")
                .arg(&stage1)
                .output()
                .expect("failed to run stage0");
            assert!(
                out.status.success(),
                "stage0 failed to build stage1\nstderr:\n{}",
                String::from_utf8_lossy(&out.stderr)
            );
            stage1
        })
        .as_path()
}

fn gcc_include_dir() -> String {
    let out = Command::new("gcc")
        .arg("-print-file-name=include")
        .output()
        .expect("failed to run gcc -print-file-name=include");
    assert!(out.status.success(), "gcc -print-file-name=include failed");
    String::from_utf8(out.stdout)
        .expect("non-utf8 gcc include dir")
        .trim()
        .to_string()
}

/// hibiki/layer_shell.kz 用の -I 群。m16d の 7 本に加えてリポジトリの hibiki/
/// （生成済み protocol ヘッダ wlr-layer-shell-unstable-v1-protocol.h の置き場所）を足す。
fn layer_glue_include_dirs() -> Vec<String> {
    vec![
        "/usr/include/wlroots-0.19".to_string(),
        "/usr/include/pixman-1".to_string(),
        "/usr/include/libdrm".to_string(),
        gcc_include_dir(),
        "/usr/local/include".to_string(),
        "/usr/include".to_string(),
        repo_root().join("hibiki").to_string_lossy().into_owned(),
    ]
}

fn strip_line_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let mut in_str = false;
        let mut escaped = false;
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if in_str {
                out.push(b as char);
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    in_str = false;
                }
                i += 1;
            } else if b == b'"' {
                in_str = true;
                out.push('"');
                i += 1;
            } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                break;
            } else {
                out.push(b as char);
                i += 1;
            }
        }
        out.push('\n');
    }
    out
}

fn parse_quoted_str(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if !s.starts_with('"') {
        return None;
    }
    let rest = &s[1..];
    let mut val = String::new();
    let mut chars = rest.char_indices();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' {
            let (_, next_ch) = chars.next()?;
            val.push(next_ch);
        } else if ch == '"' {
            return Some((val, &rest[idx + 1..]));
        } else {
            val.push(ch);
        }
    }
    None
}

fn collect_cincludes(src: &str) -> Vec<String> {
    use std::collections::HashSet;
    let mut res = Vec::new();
    let mut seen = HashSet::new();
    for line in src.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("cinclude") {
            if rest.starts_with(char::is_whitespace) {
                if let Some((hdr, _)) = parse_quoted_str(rest) {
                    if seen.insert(hdr.clone()) {
                        res.push(hdr);
                    }
                }
            }
        }
    }
    res
}

fn collect_c_queries(src: &str) -> Vec<(String, String)> {
    use std::collections::HashSet;
    let names = [
        ("c_const", 1),
        ("c_sizeof", 1),
        ("c_alignof", 1),
        ("c_offsetof", 2),
        ("c_member_size", 2),
    ];
    let mut res = Vec::new();
    let mut seen = HashSet::new();
    let bytes = src.as_bytes();
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;

    while i < bytes.len() {
        if in_str {
            if escaped {
                escaped = false;
            } else if bytes[i] == b'\\' {
                escaped = true;
            } else if bytes[i] == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        let prev_is_ident =
            i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
        if !prev_is_ident {
            let slice = &src[i..];
            let mut matched = false;
            for (name, arity) in names {
                if let Some(after_name) = slice.strip_prefix(name) {
                    let after_ws = after_name.trim_start();
                    if let Some(after_lp) = after_ws.strip_prefix('(') {
                        if arity == 1 {
                            if let Some((a1, after_a1)) = parse_quoted_str(after_lp) {
                                if after_a1.trim_start().starts_with(')') {
                                    let kz = format!("{}(\"{}\")", name, a1);
                                    let c_expr = match name {
                                        "c_const" => format!("(long long)({})", a1),
                                        "c_sizeof" => format!("(long long)sizeof({})", a1),
                                        "c_alignof" => format!("(long long)__alignof__({})", a1),
                                        _ => unreachable!(),
                                    };
                                    if seen.insert(kz.clone()) {
                                        res.push((kz, c_expr));
                                    }
                                    i += name.len();
                                    matched = true;
                                    break;
                                }
                            }
                        } else if let Some((a1, after_a1)) = parse_quoted_str(after_lp) {
                            if let Some(after_comma) = after_a1.trim_start().strip_prefix(',') {
                                if let Some((a2, after_a2)) = parse_quoted_str(after_comma) {
                                    if after_a2.trim_start().starts_with(')') {
                                        let kz = format!("{}(\"{}\", \"{}\")", name, a1, a2);
                                        let c_expr = match name {
                                            "c_offsetof" => {
                                                format!("(long long)offsetof({}, {})", a1, a2)
                                            }
                                            "c_member_size" => {
                                                format!("(long long)sizeof((({} *)0)->{})", a1, a2)
                                            }
                                            _ => unreachable!(),
                                        };
                                        if seen.insert(kz.clone()) {
                                            res.push((kz, c_expr));
                                        }
                                        i += name.len();
                                        matched = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if matched {
                continue;
            }
        }
        i += 1;
    }
    res
}

// ---- 受け入れテスト本体 ----

/// 4 プロトコルの global が公開されていること（+ screencopy の前提となる
/// wl_output と zxdg_output_manager_v1）。
#[test]
fn m17b_protocol_globals_published() {
    let rt = TempDir::new("globals");
    let dumper = build_registry_dumper(rt.path());
    let (mut wm, _wm_rx, wl_sock, _ctl_sock) = spawn_hibiki(rt.path(), &[]);

    let out = Command::new(&dumper)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .output()
        .expect("run registry_dumper");
    assert_eq!(
        out.status.code(),
        Some(0),
        "registry_dumper failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    // 設計書が固定する version は layer-shell の 4 のみ（ON_DEMAND は v4 の機能、
    // wlr_layer_shell_v1_create(display, 4)）。それ以外の global は存在だけを確認する
    // （version は wlroots 実装の管理で設計契約外）。
    assert!(
        stdout.lines().any(|l| l == "global zwlr_layer_shell_v1 4"),
        "zwlr_layer_shell_v1 must be published as version 4:\n{}",
        stdout
    );
    let required = [
        "global zwlr_screencopy_manager_v1 ",
        "global zwp_text_input_manager_v3 ",
        "global zwp_input_method_manager_v2 ",
        "global zxdg_output_manager_v1 ",
        "global wl_output ",
    ];
    for prefix in required {
        assert!(
            stdout.lines().any(|l| l.starts_with(prefix)),
            "missing global {:?} in registry dump:\n{}",
            prefix,
            stdout
        );
    }

    send_sigterm(&wm);
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// grim がヘッドレス出力のフレームを 1280x720 の PNG として取得できること。
#[test]
fn m17b_screencopy_grim_frame_capture() {
    let rt = TempDir::new("screencopy");
    let (mut wm, _wm_rx, wl_sock, _ctl_sock) = spawn_hibiki(rt.path(), &[]);
    let shot = rt.path().join("shot.png");

    let mut grim = Command::new("grim")
        .arg(&shot)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn grim (is grim installed?)");
    let status = wait_with_timeout(&mut grim, Duration::from_secs(15));
    assert_eq!(
        status.code(),
        Some(0),
        "grim did not exit 0 (stderr lost to pipe); PNG path: {:?}",
        shot
    );

    let png = fs::read(&shot)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", shot, e));
    assert!(
        png.len() > 1000,
        "PNG is too small ({} bytes) at {:?}",
        png.len(),
        shot
    );
    let sig: [u8; 8] = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    assert!(
        png.starts_with(&sig),
        "not a PNG file at {:?}: {:?}",
        shot,
        &png[..png.len().min(16)]
    );
    assert_eq!(&png[12..16], b"IHDR", "missing IHDR chunk");
    let width = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let height = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    assert_eq!(width, 1280, "unexpected PNG width {}", width);
    assert_eq!(height, 720, "unexpected PNG height {}", height);

    send_sigterm(&wm);
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// layer-shell の配置・usable area による retile・キーボードフォーカスの受け入れ。
/// 点検 1-1 への対応: `hibiki: layer-focus <namespace>` はフォーカス遷移時のみ
/// 出力する契約（設計書 D6）なので、info 収集の前に待つか、エコーまでの行を
/// collect して検査する（エコーは必ずハンドラ実行の後、hibiki/wlr_glue.kz:1080-1081）。
#[test]
fn m17b_layer_shell_usable_area_and_retile() {
    let rt = TempDir::new("layer_retile");
    let xdg_bin = build_xdg_client(rt.path());
    let layer_bin = build_layer_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

    // xdg クライアント 1 枚: 通常どおり 1280x720。
    let (mut c1, c1_rx) = spawn_client(&xdg_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    // background 層（zone 0、全辺 anchor）: 配置されるが usable は変わらない。
    let (mut bg, bg_rx) =
        spawn_layer_client(&layer_bin, "background", "m17b-bg", rt.path(), &wl_sock);
    wait_for_line(&bg_rx, Duration::from_secs(5), |l| l == "layer-configure 1280 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while background maps");
    term_and_expect_zero(&mut bg, "background bar");
    // zone 0 の unmap でも retile もフォーカス遷移も起きない。
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while background unmaps");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm while background unmaps");

    // exclusive バー（top 層、zone 100、高さ 100）を map する。
    let (mut bar, bar_rx) =
        spawn_layer_client(&layer_bin, "exclusive", "m17b-bar", rt.path(), &wl_sock);
    // バーは 1280x100 に configure され、c1 は usable area 1280x620 に再タイルされる。
    wait_for_line(&bar_rx, Duration::from_secs(5), |l| l == "layer-configure 1280 100");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 620");
    // EXCLUSIVE: バーがキーボードフォーカスを取る（info 収集の前に待つ）。
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus m17b-bar");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 100 1280 620", c1_id)
    );
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while bar mapped");

    // フルスクリーンは usable に関係なく出力全体（Mod4+f で on/off）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 620");

    // overlay 層の exclusive バー（zone 80）: 差し引きは top バーと合わせて
    // usable (0,180,1280,540) になり、最上位 EXCLUSIVE の選択は overlay が top に勝つ。
    let (mut ov, ov_rx) =
        spawn_layer_client(&layer_bin, "overlay", "m17b-overlay", rt.path(), &wl_sock);
    wait_for_line(&ov_rx, Duration::from_secs(5), |l| l == "layer-configure 1280 80");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 540");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus m17b-overlay");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 180 1280 540", c1_id)
    );
    // overlay を落とせば usable もフォーカスも top バーへ戻る
    // （unmap で一旦 none、arrange の最上位選択で m17b-bar）。
    term_and_expect_zero(&mut ov, "overlay bar");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 620");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus m17b-bar");
    // 同一レコードへの再フォーカスでは再出力しない（D6 の出力契約）。
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm after overlay unmap");

    // bottom 層の exclusive バー（zone 50）: 差し引きは usable の高さから。
    let (mut bt, bt_rx) =
        spawn_layer_client(&layer_bin, "bottom", "m17b-bottom", rt.path(), &wl_sock);
    wait_for_line(&bt_rx, Duration::from_secs(5), |l| l == "layer-configure 1280 50");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 570");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 100 1280 570", c1_id)
    );
    term_and_expect_zero(&mut bt, "bottom bar");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 620");
    // フォーカスは top バーのまま（遷移無し → layer-focus は再出力されない）。
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm while bottom bar unmaps");

    // top バーを終了: c1 は 1280x720 に戻り、フォーカス復帰を layer-focus none で観測。
    term_and_expect_zero(&mut bar, "exclusive bar");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus none");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // ON_DEMAND バー（bottom 層、zone 0、高さ 50）: usable area は変わらず、
    // map しても EXCLUSIVE 走査の対象にならない（wm 静穏）。
    let (mut bar2, bar2_rx) =
        spawn_layer_client(&layer_bin, "ondemand", "m17b-ondemand", rt.path(), &wl_sock);
    wait_for_line(&bar2_rx, Duration::from_secs(5), |l| l == "layer-configure 1280 50");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while ondemand bar maps");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm while ondemand bar maps");

    // バー内 (640, 690) を素の左クリック: ON_DEMAND フォーカス。
    // layer-focus はエコーの前に出るので、エコーまでの行を収集して検査する。
    let lines = send_ctl_collect(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 0 640 690",
        "hibiki: ctl mouse-press",
    );
    assert!(
        lines.iter().any(|l| l == "hibiki: layer-focus m17b-ondemand"),
        "expected layer-focus m17b-ondemand before echo, got:\n{}",
        lines.join("\n")
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 0 640 690",
        "hibiki: ctl mouse-release",
    );

    // バー外 (640, 360) をクリック: view へフォーカスが戻り、ON_DEMAND の
    // layer フォーカスは解除される（ミスヒット）。
    let lines = send_ctl_collect(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 0 640 360",
        "hibiki: ctl mouse-press",
    );
    assert!(
        lines.iter().any(|l| l == "hibiki: layer-focus none"),
        "expected layer-focus none before echo, got:\n{}",
        lines.join("\n")
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 0 640 360",
        "hibiki: ctl mouse-release",
    );

    // バー終了: usable 不変なので c1 は再 configure されない。
    term_and_expect_zero(&mut bar2, "ondemand bar");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while ondemand bar unmaps");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm while ondemand bar unmaps");

    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// text-input-v3 と input-method-v2 の中継（stdin 駆動の 3 相）:
/// enable（activate + surrounding + cause + content + done）→
/// (IM 側) preedit / commit_string / delete_surrounding_text + commit + grab_keyboard →
/// (TI 側) preedit（cursor 範囲込み）/ commit / delete / done →
/// update（commit 単独、再 activate 無し）→ disable（deactivate）→
/// ctl rawkey → grabkey → フォーカス移動で旧 text input へ leave。
#[test]
fn m17b_text_input_input_method_relay() {
    let rt = TempDir::new("ime_relay");
    let ti_bin = build_text_input_client(rt.path());
    let im_bin = build_input_method_client(rt.path());
    let xdg_bin = build_xdg_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

    // 1. text-input クライアント: map → enter（enable は stdin から指示する）。
    let mut ti_child = Command::new(&ti_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn text input client");
    let mut ti_stdin = ti_child.stdin.take().unwrap();
    let ti_rx = spawn_line_reader(ti_child.stdout.take().unwrap());
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "configured 1280 720");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-enter");

    // 2. enable 相: activate + surrounding + cause + content + done。
    writeln!(ti_stdin, "enable").expect("write enable to ti stdin");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-ready");

    // 3. input-method モックが中継状態を受信する（値まで固定）。
    let mut im_child = Command::new(&im_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn input method client");
    let im_rx = spawn_line_reader(im_child.stdout.take().unwrap());
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-activate");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-surrounding abc 1 2");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-cause 1");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-content 8 2");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-done");

    // 4. IM からの中継が text-input 側に届く（preedit は cursor 範囲まで固定）。
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "preedit yubi 0 4");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "commit m17b");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "delete 1 2");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-relay-done");

    // 5. commit 単独の中継: 再 activate 無しで surrounding だけ更新される。
    writeln!(ti_stdin, "update").expect("write update to ti stdin");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-surrounding xyz 3 4");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-done");

    // 6. disable の中継。
    writeln!(ti_stdin, "disable").expect("write disable to ti stdin");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-disabled");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "im-deactivate");

    // 7. キーボードグラブ: rawkey は IM の grab へ流れる
    //    （grabkey は IM プロセスの stdout に出るのでエコー待ちと競合しない。
    //    エコー契約 hibiki: ctl rawkey も固定する）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "rawkey 30 1", "hibiki: ctl rawkey");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "grabkey 30 1");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "rawkey 30 0", "hibiki: ctl rawkey");
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l == "grabkey 30 0");
    let im_status = wait_with_timeout(&mut im_child, Duration::from_secs(5));
    assert_eq!(
        im_status.code(),
        Some(0),
        "input method client should exit 0 after deactivate + grabkey release"
    );

    // 8. フォーカスが別 view へ移れば、旧 text input へ leave が届く。
    let (mut c2, _c2_rx) = spawn_client(&xdg_bin, rt.path(), &wl_sock);
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    });
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-leave");

    drop(ti_stdin);
    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));
    send_sigterm(&ti_child);
    let ti_status = wait_with_timeout(&mut ti_child, Duration::from_secs(5));
    assert_eq!(ti_status.code(), Some(0));

    send_sigterm(&wm);
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m17b_input_method_popup_surface() {
    let rt = TempDir::new("ime_popup");
    let ti_bin = build_text_input_client(rt.path());

    let xml = rt.path().join("input-method-unstable-v2.xml");
    write_file(&xml, INPUT_METHOD_V2_XML);
    let hdr = rt.path().join("input-method-unstable-v2-client-protocol.h");
    let code = rt.path().join("input-method-unstable-v2-protocol.c");
    run_wayland_scanner("client-header", &xml, &hdr);
    run_wayland_scanner("private-code", &xml, &code);

    let c_path = rt.path().join("im_popup_client.c");
    write_file(
        &c_path,
        r#"
#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include "input-method-unstable-v2-client-protocol.h"

static struct wl_compositor *comp = NULL;
static struct wl_shm *shm = NULL;
static struct wl_seat *seat = NULL;
static struct zwp_input_method_manager_v2 *imm = NULL;
static struct zwp_input_method_v2 *im = NULL;
static struct zwp_input_popup_surface_v2 *popup = NULL;
static struct wl_surface *popup_surf = NULL;
static int got_rect = 0;

static void reg_global(void *data, struct wl_registry *reg, uint32_t name,
                       const char *iface, uint32_t ver) {
    (void)data;
    if (strcmp(iface, "wl_compositor") == 0) {
        comp = wl_registry_bind(reg, name, &wl_compositor_interface, ver > 4 ? 4 : ver);
    } else if (strcmp(iface, "wl_shm") == 0) {
        shm = wl_registry_bind(reg, name, &wl_shm_interface, 1);
    } else if (strcmp(iface, "wl_seat") == 0) {
        seat = wl_registry_bind(reg, name, &wl_seat_interface, ver > 4 ? 4 : ver);
    } else if (strcmp(iface, zwp_input_method_manager_v2_interface.name) == 0) {
        imm = wl_registry_bind(reg, name, &zwp_input_method_manager_v2_interface, 1);
    }
}
static void reg_remove(void *data, struct wl_registry *reg, uint32_t name) {
    (void)data; (void)reg; (void)name;
}
static const struct wl_registry_listener reg_listener = {
    .global = reg_global,
    .global_remove = reg_remove,
};

static void popup_rect(void *data, struct zwp_input_popup_surface_v2 *p,
                       int32_t x, int32_t y, int32_t w, int32_t h) {
    (void)data; (void)p;
    printf("popup-rect %d %d %d %d\n", x, y, w, h);
    fflush(stdout);
    got_rect = 1;
}
static const struct zwp_input_popup_surface_v2_listener popup_listener = {
    .text_input_rectangle = popup_rect,
};

static void im_activate(void *d, struct zwp_input_method_v2 *m) { (void)d; (void)m; }
static void im_deactivate(void *d, struct zwp_input_method_v2 *m) { (void)d; (void)m; }
static void im_surr(void *d, struct zwp_input_method_v2 *m, const char *t, uint32_t c, uint32_t a) {
    (void)d; (void)m; (void)t; (void)c; (void)a;
}
static void im_cause(void *d, struct zwp_input_method_v2 *m, uint32_t c) { (void)d; (void)m; (void)c; }
static void im_content(void *d, struct zwp_input_method_v2 *m, uint32_t h, uint32_t p) {
    (void)d; (void)m; (void)h; (void)p;
}
static void im_done(void *d, struct zwp_input_method_v2 *m) {
    (void)d;
    if (popup == NULL && comp != NULL && shm != NULL) {
        popup_surf = wl_compositor_create_surface(comp);
        popup = zwp_input_method_v2_get_input_popup_surface(m, popup_surf);
        zwp_input_popup_surface_v2_add_listener(popup, &popup_listener, NULL);
        int w = 120, h = 40, stride = w * 4, size = stride * h;
        int fd = memfd_create("im_popup", 0);
        if (fd >= 0 && ftruncate(fd, size) == 0) {
            void *mem = mmap(NULL, size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
            if (mem != MAP_FAILED) {
                memset(mem, 0xee, size);
                munmap(mem, size);
            }
            struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
            struct wl_buffer *buf = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_ARGB8888);
            wl_surface_attach(popup_surf, buf, 0, 0);
            wl_surface_damage_buffer(popup_surf, 0, 0, w, h);
            wl_surface_commit(popup_surf);
            wl_shm_pool_destroy(pool);
            close(fd);
        }
    }
}
static void im_unavail(void *d, struct zwp_input_method_v2 *m) { (void)d; (void)m; }
static const struct zwp_input_method_v2_listener im_listener = {
    .activate = im_activate,
    .deactivate = im_deactivate,
    .surrounding_text = im_surr,
    .text_change_cause = im_cause,
    .content_type = im_content,
    .done = im_done,
    .unavailable = im_unavail,
};

int main(void) {
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return 1;
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_listener, NULL);
    wl_display_roundtrip(dpy);
    if (!imm || !seat) return 2;
    im = zwp_input_method_manager_v2_get_input_method(imm, seat);
    zwp_input_method_v2_add_listener(im, &im_listener, NULL);
    wl_display_roundtrip(dpy);
    for (int i = 0; i < 40 && !got_rect; i++) {
        if (wl_display_dispatch(dpy) < 0) break;
    }
    if (popup) zwp_input_popup_surface_v2_destroy(popup);
    if (popup_surf) wl_surface_destroy(popup_surf);
    wl_display_roundtrip(dpy);
    zwp_input_method_v2_destroy(im);
    wl_display_disconnect(dpy);
    return got_rect ? 0 : 3;
}
"#,
    );

    let popup_bin = rt.path().join("im_popup_client");
    let cc = Command::new("gcc")
        .arg(&c_path)
        .arg(&code)
        .arg("-I")
        .arg(rt.path())
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&popup_bin)
        .output()
        .expect("compile im_popup_client");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));

    let (mut wm, _wm_rx, wl_sock, _ctl_sock) = spawn_hibiki(rt.path(), &[]);

    let mut ti_child = Command::new(&ti_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn ti client");
    let mut ti_stdin = ti_child.stdin.take().unwrap();
    let ti_rx = spawn_line_reader(ti_child.stdout.take().unwrap());
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "configured 1280 720");
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-enter");
    writeln!(ti_stdin, "enable").unwrap();
    wait_for_line(&ti_rx, Duration::from_secs(10), |l| l == "ti-ready");

    let mut im_child = Command::new(&popup_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl_sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn im popup client");
    let im_rx = spawn_line_reader(im_child.stdout.take().unwrap());
    wait_for_line(&im_rx, Duration::from_secs(10), |l| l.starts_with("popup-rect "));
    let im_status = wait_with_timeout(&mut im_child, Duration::from_secs(5));
    assert_eq!(im_status.code(), Some(0), "im popup client failed: {:?}", im_status);

    drop(ti_stdin);
    send_sigterm(&ti_child);
    let _ = wait_with_timeout(&mut ti_child, Duration::from_secs(5));
    send_sigterm(&wm);
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

/// XWayland の起動（XWAYLAND_DISPLAY 行、:N 形式）と X11 ウィンドウの管理:
/// xmessage の map / ctl info（タイル位置まで固定）/ Mod4+Shift+Q での close、
/// override-redirect ウィンドウの float 1 での map / unmap と非フォーカス。
/// xmessage に -timeout を付けない（点検 1-5: タイムアウトで自然消滅すると
/// close 操作で閉じたことと区別できないため）。
#[test]
fn m17b_xwayland_window_management() {
    {
        use std::os::unix::fs::PermissionsExt;
        let x11_dir = Path::new("/tmp/.X11-unix");
        let _ = fs::create_dir_all(x11_dir);
        if let Ok(meta) = fs::metadata(x11_dir) {
            if meta.permissions().mode() & 0o1777 != 0o1777 {
                let _ = fs::set_permissions(x11_dir, fs::Permissions::from_mode(0o1777));
            }
        }
    }
    let rt = TempDir::new("xwayland");
    let ctl_bin = build_ctl_client(rt.path());
    let or_bin = build_x11_override_redirect_client(rt.path());
    let (mut wm, wm_rx, _wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

    // XWayland は lazy 起動だが DISPLAY の通知は起動時に行う。
    let xw_line = wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("XWAYLAND_DISPLAY=")
    });
    let xdisplay = xw_line
        .trim_start_matches("XWAYLAND_DISPLAY=")
        .trim()
        .to_string();
    // :N 形式（N は数字列）まで固定する（点検 1-4）。
    let colon_digits = xdisplay.strip_prefix(':').unwrap_or("");
    assert!(
        !colon_digits.is_empty() && colon_digits.chars().all(|c| c.is_ascii_digit()),
        "unexpected XWAYLAND_DISPLAY value {:?} (expected :N with numeric N)",
        xdisplay
    );

    // X11 通常ウィンドウ: xmessage（-timeout 無し。終了は close 経由のみ）。
    let mut xmsg = Command::new("xmessage")
        .arg("m17b-xwayland")
        .env("DISPLAY", &xdisplay)
        .env_remove("WAYLAND_DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn xmessage (is xmessage installed?)");
    let x_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(15), |l| {
        l.starts_with("hibiki: map ")
    }));
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    let view_line = find_view_line(&info, x_id).to_string();
    // X11 の通常ウィンドウも xdg と同じタイル配置に入る（1 枚なので全画面タイル）。
    assert_eq!(
        view_line,
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", x_id),
        "unexpected x11 view line"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", x_id)),
        "expected focused {} in:\n{}",
        x_id,
        info.join("\n")
    );

    // Mod4+Shift+Q で閉じる: xmessage が終了し unmap が出る。
    // （WM_DELETE 非対応クライアントは wlroots の XWM が XKillClient するので、
    // 終了コードは任意。wait_with_timeout がハング防止を兼ねる。）
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 81", "hibiki: ctl key");
    wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l == format!("hibiki: unmap {}", x_id)
    });
    let _xmsg_status = wait_with_timeout(&mut xmsg, Duration::from_secs(10));

    // override-redirect ウィンドウ: float 1 で載る。
    let mut or_child = Command::new(&or_bin)
        .env("DISPLAY", &xdisplay)
        .env_remove("WAYLAND_DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn x11 override-redirect client");
    let or_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(15), |l| {
        l.starts_with("hibiki: map ")
    }));
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    let or_line = find_view_line(&info, or_id).to_string();
    assert!(
        or_line.starts_with(&format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom ", or_id)),
        "override-redirect view should be floating: {:?}",
        or_line
    );
    // OR ウィンドウはキーボードフォーカスを取らない
    // （wlr_xwayland_surface_override_redirect_wants_focus のゲート）。
    assert!(
        !info.iter().any(|l| l == &format!("hibiki: focused {}", or_id)),
        "override-redirect window must not take keyboard focus:\n{}",
        info.join("\n")
    );
    let or_status = wait_with_timeout(&mut or_child, Duration::from_secs(10));
    assert_eq!(or_status.code(), Some(0));
    wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l == format!("hibiki: unmap {}", or_id)
    });

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// HIBIKI_NO_XWAYLAND=1 のとき XWayland を skip し、通常動作が保たれること。
#[test]
fn m17b_no_xwayland_env_skip() {
    let rt = TempDir::new("no_xwayland");
    let xdg_bin = build_xdg_client(rt.path());
    let (mut wm, wm_rx, wl_sock, _ctl_sock) =
        spawn_hibiki(rt.path(), &[("HIBIKI_NO_XWAYLAND", "1")]);

    // WAYLAND_DISPLAY / HIBIKI_CTL は spawn_hibiki で確認済み。
    // XWAYLAND_DISPLAY 行は出ない。
    assert_no_line_for(&wm_rx, Duration::from_millis(500), "XWAYLAND_DISPLAY");

    // 通常の Wayland クライアントは影響を受けない。
    let (mut c1, c1_rx) = spawn_client(&xdg_bin, rt.path(), &wl_sock);
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    });
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    send_sigterm(&wm);
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// hibiki/layer_shell.kz の cinclude / c_* クエリを gcc オラクルと突き合わせる
/// （tests/m16d_glue.rs が hibiki/wlr_glue.kz に対して行う検査の layer_shell.kz 版。
/// このモジュールだけ、生成 protocol ヘッダ hibiki/wlr-layer-shell-unstable-v1-protocol.h
/// を -I hibiki で解決するため、専用のオラクルテストが必要）。
/// さらに (a) cinclude が設計書の 3 個ちょうどであること、(b) 生成元 XML
/// hibiki/wlr-layer-shell-unstable-v1.xml がテスト同梱版とバイト同一であること、
/// (c) コミット済みヘッダがその XML からの wayland-scanner server-header 出力と
/// 一致すること、(d) 両ファイルが git 追跡下にあること、を検査する
/// （点検 1-2 / 1-3: 「コミット済み」を作業ツリーの一時生成物と区別する）。
#[test]
fn m17b_layer_shell_glue_queries_match_gcc() {
    let glue_kz = repo_root().join("hibiki").join("layer_shell.kz");
    assert!(
        glue_kz.exists(),
        "hibiki/layer_shell.kz must exist at {:?}",
        glue_kz
    );
    let proto_hdr = repo_root()
        .join("hibiki")
        .join("wlr-layer-shell-unstable-v1-protocol.h");
    assert!(
        proto_hdr.exists(),
        "generated protocol header must be committed at {:?}",
        proto_hdr
    );

    // 生成元 XML もコミットし、テスト同梱版とバイト同一であること。
    let xml_path = repo_root()
        .join("hibiki")
        .join("wlr-layer-shell-unstable-v1.xml");
    let committed_xml = fs::read_to_string(&xml_path)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", xml_path, e));
    assert_eq!(
        committed_xml, LAYER_SHELL_XML,
        "hibiki/wlr-layer-shell-unstable-v1.xml must be byte-identical to the test's LAYER_SHELL_XML"
    );

    // コミット済みヘッダは、その XML から wayland-scanner server-header で
    // 再生成したものとバイト単位で一致すること（生成物の出所固定）。
    {
        let regen_dir = TempDir::new("proto_regen");
        let regen = regen_dir.path().join("wlr-layer-shell-unstable-v1-protocol.h");
        run_wayland_scanner("server-header", &xml_path, &regen);
        let committed_hdr = fs::read_to_string(&proto_hdr)
            .unwrap_or_else(|e| panic!("failed to read {:?}: {}", proto_hdr, e));
        let regen_hdr = fs::read_to_string(&regen)
            .unwrap_or_else(|e| panic!("failed to read {:?}: {}", regen, e));
        assert_eq!(
            committed_hdr, regen_hdr,
            "committed protocol header must equal the wayland-scanner server-header output of the committed XML"
        );
    }

    // 両ファイルとも git 追跡下にあること（未追跡の一時生成物でないこと）。
    // factory.py の verify 複製など .git の無いディレクトリではスキップする。
    if repo_root().join(".git").exists() {
        for rel in [
            "hibiki/wlr-layer-shell-unstable-v1-protocol.h",
            "hibiki/wlr-layer-shell-unstable-v1.xml",
        ] {
            let out = Command::new("git")
                .args(["ls-files", "--", rel])
                .current_dir(repo_root())
                .output()
                .unwrap_or_else(|e| panic!("run git ls-files for {}: {}", rel, e));
            assert!(out.status.success(), "git ls-files failed for {}", rel);
            let listed = String::from_utf8_lossy(&out.stdout).trim().to_string();
            assert_eq!(
                listed, rel,
                "{} is not tracked by git (ls-files output {:?})",
                rel, listed
            );
        }
    }

    let raw = fs::read_to_string(&glue_kz)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", glue_kz, e));
    let cleaned = strip_line_comments(&raw);
    let headers = collect_cincludes(&cleaned);
    let queries = collect_c_queries(&cleaned);

    assert!(
        !headers.is_empty(),
        "no cinclude directives found in hibiki/layer_shell.kz"
    );
    assert_eq!(
        headers.len(),
        3,
        "hibiki/layer_shell.kz must have exactly the 3 cincludes the design fixes, got {:?}",
        headers
    );
    for h in [
        "wlr/types/wlr_layer_shell_v1.h",
        "wlr/types/wlr_scene.h",
        "wlr/util/box.h",
    ] {
        assert!(
            headers.iter().any(|x| x == h),
            "hibiki/layer_shell.kz must cinclude {:?} (got {:?})",
            h,
            headers
        );
    }
    assert!(
        !queries.is_empty(),
        "no c_* queries found in hibiki/layer_shell.kz"
    );

    let dir = TempDir::new("layer_oracle");
    let include_dirs = layer_glue_include_dirs();
    let defines = ["WLR_USE_UNSTABLE", "_GNU_SOURCE"];

    let mut kz_src = String::new();
    for h in &headers {
        kz_src.push_str(&format!("cinclude \"{}\"\n", h));
    }
    kz_src.push_str("\nmain() {\n");
    for (kz_expr, _) in &queries {
        kz_src.push_str(&format!("    print({})\n", kz_expr));
    }
    kz_src.push_str("}\n");

    let kz_path = dir.path().join("queries.kz");
    let kz_bin = dir.path().join("queries_bin");
    fs::write(&kz_path, &kz_src).expect("write queries.kz");

    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(format!(
            "ulimit -v {}; exec timeout {} \"$0\" \"$@\"",
            MEMORY_LIMIT_KB, TIME_LIMIT_SECS as u64
        ))
        .arg(build_stage1())
        .env("KAZE_RUNTIME_C", runtime_c_path())
        .arg(&kz_path)
        .arg("-o")
        .arg(&kz_bin);
    for d in &include_dirs {
        cmd.arg("-I").arg(d);
    }
    for def in &defines {
        cmd.arg("-D").arg(def);
    }

    let start = Instant::now();
    let comp = cmd.output().expect("run stage1 under ulimit/timeout");
    let elapsed = start.elapsed();
    assert!(
        comp.status.success(),
        "stage1 failed to compile layer_shell.kz queries (exit={:?}, {:.2}s)\nstderr:\n{}",
        comp.status.code(),
        elapsed.as_secs_f64(),
        String::from_utf8_lossy(&comp.stderr)
    );
    assert!(
        elapsed.as_secs_f64() < TIME_LIMIT_SECS,
        "query compile took {:.2}s (>= {}s)",
        elapsed.as_secs_f64(),
        TIME_LIMIT_SECS
    );

    let run = Command::new(&kz_bin).output().expect("run queries_bin");
    assert!(
        run.status.success(),
        "queries_bin failed: {:?}",
        run.status.code()
    );
    let kaze_out = String::from_utf8(run.stdout).expect("utf8 stdout");

    let mut c_src = String::from("#include <stddef.h>\n#include <stdio.h>\n");
    for h in &headers {
        c_src.push_str(&format!("#include <{}>\n", h));
    }
    c_src.push_str("\nint main(void) {\n");
    for (_, c_expr) in &queries {
        c_src.push_str(&format!("    printf(\"%lld\\n\", {});\n", c_expr));
    }
    c_src.push_str("    return 0;\n}\n");

    let c_path = dir.path().join("oracle.c");
    let bin_path = dir.path().join("oracle_bin");
    fs::write(&c_path, &c_src).expect("write oracle.c");
    let mut gcc = Command::new("gcc");
    gcc.arg("-std=gnu11").arg(&c_path);
    for d in &include_dirs {
        gcc.arg("-I").arg(d);
    }
    for def in &defines {
        gcc.arg("-D").arg(def);
    }
    gcc.arg("-o").arg(&bin_path);
    let comp = gcc.output().expect("run gcc oracle");
    assert!(
        comp.status.success(),
        "gcc oracle compile failed\nstderr:\n{}",
        String::from_utf8_lossy(&comp.stderr)
    );
    let run = Command::new(&bin_path).output().expect("run oracle_bin");
    assert!(
        run.status.success(),
        "oracle_bin failed: {:?}\nstderr:\n{}",
        run.status.code(),
        String::from_utf8_lossy(&run.stderr)
    );
    let gcc_out = String::from_utf8(run.stdout).expect("non-utf8 oracle stdout");

    let k_lines: Vec<&str> = kaze_out.lines().collect();
    let g_lines: Vec<&str> = gcc_out.lines().collect();
    assert_eq!(k_lines.len(), queries.len());
    assert_eq!(g_lines.len(), queries.len());
    for (idx, ((kz_expr, _), (kl, gl))) in queries
        .iter()
        .zip(k_lines.iter().zip(g_lines.iter()))
        .enumerate()
    {
        assert_eq!(
            kl, gl,
            "query #{} ({}) mismatch: kaze={} vs gcc={}",
            idx, kz_expr, kl, gl
        );
    }
}
