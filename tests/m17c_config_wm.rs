// M17c 受け入れテスト
// hibiki に設定ファイル読み込み・タブレイアウト・スクラッチパッド・リサイズモードを追加する。
//
// この段（工程 01 設計の見直し）では実装を書かない。本ファイルは設計書の契約を
// 固定する受け入れテストであり、実装（次工程）が入るまで実行しても通らない。
// 工程 02 点検（audit.md）の正しい指摘を反映:
//   1. m17c_config_parser_pure_logic        設定パーサの純粋ロジック（hibiki/config.kz）。
//                                          変数（set 行の非展開・循環 8 回打ち切り）・
//                                          include（包括ファイル基準・二重 include・
//                                          ワイルドカード無視・絶対パス）・move 4 方向・
//                                          keysym 対合の数字段全件・Caps 無視・
//                                          extern/cinclude 個数の不変まで固定。
//   2. m17c_wm_tab_scratch_resize_pure_logic WM 純粋ロジックの追加分（hibiki/wm.kz）。
//                                          負オフセット・極小 usable の 90% 中央配置込み。
//   3. m17c_config_search_order             -c / HIBIKI_CONFIG / ~/.config/hibiki/config の順。
//                                          不在 -c のフォールバック・HIBIKI_CONFIG 空文字・
//                                          候補ゼロ起動（reload は no-op）・-s との共存。
//   4. m17c_config_exec_bindsym_reload      exec 1 回・bindsym で WM アクション全種・
//                                          reload は config 経由と既定の両方（exec 非再実行・
//                                          探索順の再実行なし・既定キーの上書き・Alt 語彙）。
//   5. m17c_tab_layout_toggle              タブ切替・フォーカス・per-workspace 状態・
//                                          フルスクリーン優先・フローティング非巻き込み。
//   6. m17c_scratchpad_hide_show_toggle     退避・90% 中央表示・再非表示・退避中 ws 分離・
//                                          別 ws 表示・floating toggle 復帰・複数枚の最後勝ち・
//                                          view_at 除外・破棄リセット。
//   7. m17c_resize_mode_grow_shrink_exit    モード行・10px 伸縮・幅/高さの下限 1・
//                                          Return/Escape（修飾無視）・非フローティングと
//                                          対象無しの no-op・info 幾何不変。
//
// テーマ指定の隔離条件:
//   - hibiki の headless 起動には必ず HIBIKI_NO_XWAYLAND=1 を付ける
//     （hibiki/wlr_glue.kz:698 が XWayland 生成をスキップ。bwrap 隔離でも X が不要）。
//   - 既定パス ~/.config/hibiki/config を読む仕様のため、起動環境は毎回
//     HOME=<TempDir> へ向け、HIBIKI_CONFIG は env_remove した上で個別に与える。
//   - git ls-files には依存しない（.git の無い複製環境でも通る）。
//     「コミット済み」相当の検証（config.kz の純粋性）はファイル内容の検査で行う。
//   - テストが作る設定ファイル・C ソース・実行ファイルはすべて TempDir 内
//     （tests/m12_hibiki.rs:328-499 と同じ方針。hibiki/ には 1 バイトも置かない）。

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

static COUNTER: AtomicUsize = AtomicUsize::new(0);
static HIBIKI_BIN: OnceLock<PathBuf> = OnceLock::new();

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kaze_m17c_test_{}_{}_{}",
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

/// hibiki を headless で起動する。このファイルの全起動に適用される隔離:
/// HIBIKI_NO_XWAYLAND=1 常時、HOME=<rt>、HIBIKI_CONFIG / WAYLAND_DISPLAY / DISPLAY 除去。
/// extra_envs は除去の後に適用する（HOME や HIBIKI_CONFIG の上書きに使える）。
/// extra_args は hibiki 本体への引数（-c <path> 等）。
fn spawn_hibiki(
    rt: &Path,
    extra_envs: &[(&str, &str)],
    extra_args: &[&str],
) -> (Child, mpsc::Receiver<String>, String, String) {
    let bin = ensure_hibiki_built();
    let mut cmd = Command::new(bin);
    cmd.env("XDG_RUNTIME_DIR", rt)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("HIBIKI_NO_XWAYLAND", "1")
        .env("HOME", rt)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("HIBIKI_CONFIG")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }
    for a in extra_args {
        cmd.arg(a);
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

fn build_test_wayland_client(dir: &Path) -> PathBuf {
    let xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let hdr = dir.join("xdg-shell-client-protocol.h");
    let code = dir.join("xdg-shell-protocol.c");

    let s1 = Command::new("wayland-scanner")
        .args(["client-header", xml])
        .arg(&hdr)
        .status()
        .expect("wayland-scanner client-header");
    assert!(s1.success(), "wayland-scanner client-header failed");

    let s2 = Command::new("wayland-scanner")
        .args(["private-code", xml])
        .arg(&code)
        .status()
        .expect("wayland-scanner private-code");
    assert!(s2.success(), "wayland-scanner private-code failed");

    let client_c = dir.join("client.c");
    fs::write(
        &client_c,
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
        /* wait for configure events or close */
    }
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    )
    .expect("write client.c");

    let client_bin = dir.join("test_wl_client");
    let cc = Command::new("gcc")
        .arg(&client_c)
        .arg(&code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&client_bin)
        .output()
        .expect("compile test_wl_client");
    assert!(
        cc.status.success(),
        "failed to compile test_wl_client:\n{}",
        String::from_utf8_lossy(&cc.stderr)
    );
    client_bin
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

fn query_info(ctl_bin: &Path, ctl_sock: &str, wm_rx: &mpsc::Receiver<String>) -> Vec<String> {
    send_ctl(ctl_bin, ctl_sock, "info");
    collect_until(wm_rx, Duration::from_secs(5), |l| l == "hibiki: ctl info")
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

/// パスの内容が expected になるまで待つ（exec マーカーの確認用）。
fn wait_for_file_content(path: &Path, expected: &str, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(s) = fs::read_to_string(path) {
            if s == expected {
                return;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    panic!(
        "file {:?} did not contain {:?} within {:?}",
        path, expected, timeout
    );
}

/// duration の間、パスが作られ続けていないことを確認する。
fn assert_no_file_for(path: &Path, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        assert!(
            !path.exists(),
            "file {:?} unexpectedly exists (should not have been created)",
            path
        );
        thread::sleep(Duration::from_millis(25));
    }
}

/// send_ctl してエコー行までの全行を収集する。mode 行がエコーより前に出る契約
/// （D11）を順序込みで固定し、目的行以外の取りこぼしを無くす。
fn send_ctl_collect(
    ctl_bin: &Path,
    ctl_sock: &str,
    wm_rx: &mpsc::Receiver<String>,
    msg: &str,
) -> Vec<String> {
    send_ctl(ctl_bin, ctl_sock, msg);
    collect_until(wm_rx, Duration::from_secs(5), |l| l == "hibiki: ctl key")
}

/// duration の間、パスの内容が expected から変化しないことを確認する。
/// reload が exec を再実行した場合、fork した子の追記は親の echo より遅れ得る
/// ため、1 回の読み出しだけでは検出できない（工程 02 点検 1-9）。
fn assert_file_content_stable(path: &Path, expected: &str, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        let s = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {:?}: {}", path, e));
        assert_eq!(
            s, expected,
            "content of {:?} changed (reload must not re-run exec lines)",
            path
        );
        thread::sleep(Duration::from_millis(25));
    }
}

/// 純粋 Kaze ロジックのドライバをコンパイルして stdout を返す
/// （tests/m17a_workspaces.rs:544-687 と同じ形式）。
fn compile_kaze_driver(dir: &Path, source: &str) -> (PathBuf, PathBuf) {
    let src = dir.join("driver.kz");
    let bin = dir.join("driver_bin");
    fs::write(&src, source).expect("write driver.kz");
    let comp = Command::new(kaze_bin())
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("compile driver.kz");
    assert!(
        comp.status.success(),
        "compile failed for {:?}:\n{}",
        src,
        String::from_utf8_lossy(&comp.stderr)
    );
    (bin, src)
}

fn run_kaze_driver(
    bin: &Path,
    cwd: &Path,
    envs: &[(&str, &str)],
) -> String {
    let mut cmd = Command::new(bin);
    cmd.current_dir(cwd);
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().expect("run driver_bin");
    assert_eq!(
        out.status.code(),
        Some(0),
        "driver exited nonzero:\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

// ---- 純粋ロジック（設計 §1・§2: hibiki/config.kz / hibiki/wm.kz の追加分） ----

/// 設定パーサの純粋ロジック。hibiki/config.kz は cinclude も extern も持たない
/// 純粋モジュールでなければならない（設計 §1・D1）。パース結果の直列化形式は
/// "<mods>\t<keysym>\t<action>\t<arg>[\t<exec>]"（exec が空なら第 5 フィールド無し）。
#[test]
fn m17c_config_parser_pure_logic() {
    let root = repo_root();
    let config_kz = root.join("hibiki/config.kz");
    assert!(
        config_kz.exists(),
        "hibiki/config.kz must exist at {:?} (M17c 設計 §1)",
        config_kz
    );
    let raw = fs::read_to_string(&config_kz)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", config_kz, e));
    assert!(
        !raw.contains("cinclude"),
        "hibiki/config.kz must stay a pure module (no cinclude)"
    );
    assert!(
        !raw.contains("extern"),
        "hibiki/config.kz must not declare externs (built-ins only)"
    );
    // wm.kz の純粋性回帰（M17a 設計 :29 の契約）。
    let wm_kz = root.join("hibiki/wm.kz");
    let wm_raw = fs::read_to_string(&wm_kz)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", wm_kz, e));
    assert!(!wm_raw.contains("cinclude"), "hibiki/wm.kz gained a cinclude");
    assert!(!wm_raw.contains("extern"), "hibiki/wm.kz gained an extern");

    // main.kz が config.kz を use していること（設計 §3。工程 02 点検 2-6:
    // 動作は間接担保だが use の存在自体も固定する）。
    let main_kz = root.join("hibiki/main.kz");
    let main_raw = fs::read_to_string(&main_kz)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", main_kz, e));
    assert!(
        main_raw.contains("use \"config.kz\""),
        "hibiki/main.kz must use config.kz (M17c 設計 §3)"
    );

    // wlr_glue.kz / layer_shell.kz の extern・cinclude は 1 個も増えない
    // （設計 §4・実機の確認 1）。m16d はクエリ内容を gcc と突き合わせるだけなので
    // 個数の上限は検査しない——ゆえにここで現行値を固定する（工程 02 点検 2-6）。
    let glue_raw = fs::read_to_string(root.join("hibiki/wlr_glue.kz"))
        .unwrap_or_else(|e| panic!("failed to read hibiki/wlr_glue.kz: {}", e));
    let glue_externs = glue_raw
        .lines()
        .filter(|l| l.starts_with("extern "))
        .count();
    let glue_cincludes = glue_raw
        .lines()
        .filter(|l| l.starts_with("cinclude"))
        .count();
    assert_eq!(
        glue_externs, 142,
        "hibiki/wlr_glue.kz must not gain externs (M17c adds none)"
    );
    assert_eq!(
        glue_cincludes, 41,
        "hibiki/wlr_glue.kz must not gain cincludes (M17c adds none)"
    );
    let layer_raw = fs::read_to_string(root.join("hibiki/layer_shell.kz"))
        .unwrap_or_else(|e| panic!("failed to read hibiki/layer_shell.kz: {}", e));
    let layer_externs = layer_raw
        .lines()
        .filter(|l| l.starts_with("extern "))
        .count();
    let layer_cincludes = layer_raw
        .lines()
        .filter(|l| l.starts_with("cinclude"))
        .count();
    assert_eq!(
        layer_externs, 6,
        "hibiki/layer_shell.kz extern count changed (M17c must not touch it)"
    );
    assert_eq!(
        layer_cincludes, 3,
        "hibiki/layer_shell.kz cinclude count changed (M17c must not touch it)"
    );

    let dir = TempDir::new("cfg_pure");

    // メイン fixture: 変数（2 段展開・set 行の非展開と再定義・逐次定義）・
    // 全コマンド語彙（move 4 方向を含む）・--to-code・破棄対象
    // （語彙外コマンド・未知キー名・未知修飾名・combo の形破り・exec 単独・
    //   exec の \t 入り・不正 set 行・ゴミ行）。
    let main_conf = dir.path().join("main.conf");
    fs::write(
        &main_conf,
        concat!(
            "# m17c parser fixture\n",
            "set $mod Mod4\n",
            "set $term foot -e bash\n",
            "set $b Mod4\n",
            "set $a $b\n",
            "set novar Mod4\n",
            "set $empty\n",
            "set $q Mod4\n",
            "set $p $q\n",
            "set $q Mod1\n",
            "bindsym $later+y exit\n",
            "set $later Mod4\n",
            "exec printf hello\n",
            "exec printf world\n",
            "exec printf bad\ttab\n",
            "bindsym $a+x exit\n",
            "bindsym $mod+Shift+e exit\n",
            "bindsym $mod+Return exec $term\n",
            "bindsym $mod+Ctrl+x kill\n",
            "bindsym $mod+1 workspace number 1\n",
            "bindsym $mod+0 workspace number 10\n",
            "bindsym $mod+Shift+2 move container to workspace number 2\n",
            "bindsym $mod+h focus left\n",
            "bindsym $mod+j focus down\n",
            "bindsym $mod+k focus up\n",
            "bindsym $mod+l focus right\n",
            "bindsym $mod+Shift+h move left\n",
            "bindsym $mod+Shift+j move down\n",
            "bindsym $mod+Shift+k move up\n",
            "bindsym $mod+Shift+l move right\n",
            "bindsym $p+z exit\n",
            "bindsym $mod+w layout toggle\n",
            "bindsym $mod+t layout tabbed\n",
            "bindsym $mod+b layout default\n",
            "bindsym $mod+f fullscreen\n",
            "bindsym $mod+space floating toggle\n",
            "bindsym $mod+Shift+minus move scratchpad\n",
            "bindsym $mod+minus scratchpad show\n",
            "bindsym $mod+r mode \"resize\"\n",
            "bindsym $mod+Escape mode \"default\"\n",
            "bindsym $mod+Shift+c reload\n",
            "bindsym --to-code $mod+x exec to-code-ok\n",
            "bindsym $mod+Hyper+x exit\n",
            "bindsym $mod+q unknown-command\n",
            "bindsym $mod+Nonexistent exit\n",
            "bindsym $mod exit\n",
            "bindsym $mod+ exit\n",
            "bindsym +x exit\n",
            "bindsym $empty+x exit\n",
            "plain_garbage_line\n"
        ),
    )
    .expect("write main.conf");

    // include fixture: 相対解決・不在無視・~ 展開・A→B→A 循環。
    let part_conf = dir.path().join("part.conf");
    fs::write(&part_conf, "bindsym $mod+z exec from-part\n").expect("write part.conf");
    let top_conf = dir.path().join("top.conf");
    fs::write(
        &top_conf,
        r#"set $mod Mod4
include part.conf
include missing.conf
include ~/tilde.conf
include cyc_a.conf
bindsym $mod+p exec from-top
"#,
    )
    .expect("write top.conf");
    let cyc_a = dir.path().join("cyc_a.conf");
    fs::write(
        &cyc_a,
        "include cyc_b.conf\nbindsym $mod+a exec from-cyc-a\n",
    )
    .expect("write cyc_a.conf");
    let cyc_b = dir.path().join("cyc_b.conf");
    fs::write(
        &cyc_b,
        "include cyc_a.conf\nbindsym $mod+b exec from-cyc-b\n",
    )
    .expect("write cyc_b.conf");
    let home_dir = dir.path().join("home");
    fs::create_dir_all(&home_dir).expect("mkdir home");
    fs::write(
        home_dir.join("tilde.conf"),
        "bindsym $mod+t exec from-tilde\n",
    )
    .expect("write tilde.conf");

    // include の基準ディレクトリ契約（工程 02 点検 1-8）: 包括ファイルは
    // ドライバの cwd とは別のサブディレクトリに置く。cwd 基準の実装では
    // sub/inner.conf も ../sibling.conf も見付からず binds が欠ける。
    let conf_dir = dir.path().join("conf");
    let sub_dir = conf_dir.join("sub");
    fs::create_dir_all(&sub_dir).expect("mkdir conf/sub");
    let inner_conf = sub_dir.join("inner.conf");
    fs::write(
        &inner_conf,
        concat!(
            "bindsym $mod+i exec from-inner\n",
            "exec printf from-inner-exec\n"
        ),
    )
    .expect("write inner.conf");
    let sibling_conf = dir.path().join("sibling.conf");
    fs::write(&sibling_conf, "bindsym $mod+s exec from-sibling\n")
        .expect("write sibling.conf");
    let other_conf = dir.path().join("other.conf");
    fs::write(&other_conf, "bindsym $mod+o exec from-other\n")
        .expect("write other.conf");
    // include *.conf を語彙的 1 パスとして扱うことの証人: このファイルを
    // include する文言は無い。誤って glob 展開すると from-extra が現れる。
    fs::write(
        conf_dir.join("extra.conf"),
        "bindsym $mod+e exec from-extra\n",
    )
    .expect("write extra.conf");
    let top2_conf = conf_dir.join("top2.conf");
    let top2_src = format!(
        concat!(
            "set $mod Mod4\n",
            "set $inc sub/inner.conf\n",
            "include $inc\n",
            "include ./sub/inner.conf\n",
            "include ../sibling.conf\n",
            "include nomatch*.conf\n",
            "include {}\n",
            "include *.conf\n",
            "bindsym $mod+n exec from-top2\n"
        ),
        other_conf.display()
    );
    fs::write(&top2_conf, &top2_src).expect("write top2.conf");

    // トップレベルパスの ~ 展開（HOME 内）と相対パス（ドライバ cwd 内）。
    fs::write(
        home_dir.join("m17c-home.conf"),
        "set $mod Mod4\nbindsym $mod+h exec from-home\n",
    )
    .expect("write m17c-home.conf");
    fs::write(
        dir.path().join("reltop.conf"),
        "set $mod Mod4\nbindsym $mod+v exec from-reltop\n",
    )
    .expect("write reltop.conf");
    // 0 バイトの設定ファイル（工程 02 点検 2-1）。
    let empty_conf = dir.path().join("empty.conf");
    fs::write(&empty_conf, "").expect("write empty.conf");

    let (driver_bin, _src) = compile_kaze_driver(
        dir.path(),
        &format!(
            r#"use "{}"

main() {{
    // 存在しないパスと 0 バイトファイル: 空設定（read_file の exit(1) 回避契約）。
    empty = config_load("/nonexistent/m17c/no-such.conf")
    print(empty.binds + "|")
    print(empty.execs + "|")
    zero = config_load(env("M17C_EMPTY"))
    print(zero.binds + "|")
    print(zero.execs + "|")

    // メイン fixture: 直列化 27 行。
    main_cfg = config_load(env("M17C_MAIN"))
    print(main_cfg.binds)
    print("--")
    print(main_cfg.execs)

    // include fixture: part / ~ / 循環。不在 include は無視。
    top_cfg = config_load(env("M17C_TOP"))
    print(top_cfg.binds)
    print("--")
    print(top_cfg.execs)

    // include の基準ディレクトリ（ドライバの cwd は conf/ の外）。
    top2_cfg = config_load(env("M17C_TOP2"))
    print(top2_cfg.binds)
    print("--")
    print(top2_cfg.execs)

    // トップレベルパスの ~ 展開と相対パス。
    home_cfg = config_load("~/m17c-home.conf")
    print(home_cfg.binds)
    rel_cfg = config_load("reltop.conf")
    print(rel_cfg.binds)

    // bind_lookup: 修飾完全一致・対合照合・Caps 無視・後勝ち。
    print(bind_lookup(main_cfg.binds, 64, 120))
    print(bind_lookup(main_cfg.binds, 68, 120))
    print(bind_lookup(main_cfg.binds, 65, 101))
    print(bind_lookup(main_cfg.binds, 65, 69))
    print(bind_lookup(main_cfg.binds, 65, 99))
    print(bind_lookup(main_cfg.binds, 65, 67))
    print(bind_lookup(main_cfg.binds, 65, 45))
    print(bind_lookup(main_cfg.binds, 65, 95))
    print(bind_lookup(main_cfg.binds, 65, 64))
    print(bind_lookup(main_cfg.binds, 64, 49))
    print(bind_lookup(main_cfg.binds, 65, 33))
    print(bind_lookup(main_cfg.binds, 64, 65307))
    print(bind_lookup(main_cfg.binds, 8, 65307))
    print(bind_lookup(main_cfg.binds, 66, 120))
    print(bind_lookup(main_cfg.binds, 67, 101))
    print(bind_lookup("", 64, 119))
    dup = "64\t119\t31\t0\tfirst\n64\t119\t31\t0\tsecond"
    print(bind_lookup(dup, 64, 119))
    print(bind_lookup(dup, 64, 120))

    // コマンド語彙の直接検査。
    print(config_command_encode("exit"))
    print(config_command_encode("exec foot"))
    print(config_command_encode("exec"))
    print(config_command_encode("move left"))
    print(config_command_encode("move down"))
    print(config_command_encode("move up"))
    print(config_command_encode("move right"))
    print(config_command_encode("workspace number 3"))
    print(config_command_encode("workspace number 0"))
    print(config_command_encode("workspace number 11"))
    print(config_command_encode("move container to workspace number 10"))
    print(config_command_encode("move container to workspace number 11"))
    print(config_command_encode("mode \"resize\""))
    print(config_command_encode("mode default"))
    print(config_command_encode("frobnicate"))
    print(config_command_encode("workspace number abc"))

    // 修飾名・キー名。
    print(config_mod_bits("Shift"))
    print(config_mod_bits("Ctrl"))
    print(config_mod_bits("Control"))
    print(config_mod_bits("Alt"))
    print(config_mod_bits("Mod1"))
    print(config_mod_bits("Mod4"))
    print(config_mod_bits("Super"))
    print(config_mod_bits("Logo"))
    print(config_mod_bits("Hyper"))

    print(config_key_name_keysym("a"))
    print(config_key_name_keysym("z"))
    print(config_key_name_keysym("0"))
    print(config_key_name_keysym("9"))
    print(config_key_name_keysym("A"))
    print(config_key_name_keysym("Z"))
    print(config_key_name_keysym("1"))
    print(config_key_name_keysym("8"))
    print(config_key_name_keysym("Return"))
    print(config_key_name_keysym("Escape"))
    print(config_key_name_keysym("Space"))
    print(config_key_name_keysym("Tab"))
    print(config_key_name_keysym("Left"))
    print(config_key_name_keysym("Down"))
    print(config_key_name_keysym("Up"))
    print(config_key_name_keysym("Right"))
    print(config_key_name_keysym("minus"))
    print(config_key_name_keysym("underscore"))
    print(config_key_name_keysym("Mod4"))

    // Shift で対になる keysym（対合）。数字段の全対と逆方向。
    print(keysym_shift_pair(99))
    print(keysym_shift_pair(67))
    print(keysym_shift_pair(45))
    print(keysym_shift_pair(95))
    print(keysym_shift_pair(49))
    print(keysym_shift_pair(50))
    print(keysym_shift_pair(51))
    print(keysym_shift_pair(52))
    print(keysym_shift_pair(53))
    print(keysym_shift_pair(54))
    print(keysym_shift_pair(55))
    print(keysym_shift_pair(56))
    print(keysym_shift_pair(57))
    print(keysym_shift_pair(33))
    print(keysym_shift_pair(64))
    print(keysym_shift_pair(35))
    print(keysym_shift_pair(36))
    print(keysym_shift_pair(37))
    print(keysym_shift_pair(94))
    print(keysym_shift_pair(38))
    print(keysym_shift_pair(42))
    print(keysym_shift_pair(40))
    print(keysym_shift_pair(48))
    print(keysym_shift_pair(41))
    print(keysym_shift_pair(104))
    print(keysym_shift_pair(65361))

    // 変数展開: 2 段・未知変数の保存・1 回分・循環の 8 回打ち切り。
    vars: map[str, str] = {{}}
    vars["mod"] = "Mod4"
    vars["term"] = "foot -e bash"
    vars["b"] = "Mod4"
    vars["a"] = "$b"
    print(config_expand_vars("bindsym $mod+Return exec $term", vars))
    print(config_expand_vars("$unknown stays", vars))
    print(config_expand_vars("$a+x", vars))
    print(config_expand_once("$a+x", vars))
    cyc: map[str, str] = {{}}
    cyc["s"] = "$s"
    cyc["x"] = "$y"
    cyc["y"] = "$x"
    print(config_expand_vars("$s!", cyc))
    print(config_expand_vars("$x+a", cyc))
    print(config_expand_vars("$y+a", cyc))

    // パスヘルパー。
    print(path_dirname("/a/b/c.conf"))
    print(path_dirname("c.conf"))
    print(path_dirname("/top.conf"))
    print(path_join2("/a/b", "c.conf"))
    print(path_join2("/a/b/", "c.conf"))
    print(path_join2("/a/b", "/abs.conf"))
    print(path_join2(".", "rel.conf"))
    print(path_normalize("/a/./b/../c.conf"))
    print(path_normalize("rel/./x.conf"))
    print(path_normalize("/root.conf"))
    print(path_expand_home("~/x.conf"))
    print(path_expand_home("/x.conf"))
}}
"#,
            config_kz.display()
        ),
    );

    let stdout = run_kaze_driver(
        &driver_bin,
        dir.path(),
        &[
            ("M17C_MAIN", main_conf.as_os_str().to_string_lossy().as_ref()),
            ("M17C_TOP", top_conf.as_os_str().to_string_lossy().as_ref()),
            ("M17C_TOP2", top2_conf.as_os_str().to_string_lossy().as_ref()),
            ("M17C_EMPTY", empty_conf.as_os_str().to_string_lossy().as_ref()),
            ("HOME", home_dir.as_os_str().to_string_lossy().as_ref()),
        ],
    );

    let expected = [
        // 存在しないパスと 0 バイトファイル: 空設定。
        "|",
        "|",
        "|",
        "|",
        // main.conf の binds（直列化 27 行、ファイル順）。
        "64\t120\t23\t0",                       // $a+x → Mod4+x（2 段変数展開）→ exit
        "65\t101\t23\t0",                       // $mod+Shift+e → exit
        "64\t65293\t31\t0\tfoot -e bash",       // $mod+Return exec $term
        "68\t120\t22\t0",                       // $mod+Ctrl+x → kill
        "64\t49\t10\t1",                        // $mod+1 → workspace number 1
        "64\t48\t10\t10",                       // $mod+0 → workspace number 10
        "65\t50\t11\t2",                        // $mod+Shift+2 → move container to ws2
        "64\t104\t12\t0",                       // focus left
        "64\t106\t13\t0",                       // focus down
        "64\t107\t14\t0",                       // focus up
        "64\t108\t15\t0",                       // focus right
        "65\t104\t16\t0",                       // move left
        "65\t106\t17\t0",                       // move down
        "65\t107\t18\t0",                       // move up
        "65\t108\t19\t0",                       // move right
        "8\t122\t23\t0",                        // $p+z: set 行は展開せず使用時に $q→Mod1
        "64\t119\t26\t2",                       // layout toggle
        "64\t116\t26\t0",                       // layout tabbed
        "64\t98\t26\t1",                        // layout default
        "64\t102\t20\t0",                       // fullscreen
        "64\t32\t21\t0",                        // floating toggle
        "65\t45\t27\t0",                        // move scratchpad
        "64\t45\t28\t0",                        // scratchpad show
        "64\t114\t29\t1",                       // mode "resize"
        "64\t65307\t29\t0",                     // mode "default"
        "65\t99\t30\t0",                        // reload
        "64\t120\t31\t0\tto-code-ok",           // --to-code 受理
        // 定義前使用・未知コマンド・未知キー名・未知修飾名・combo の形破り・
        // 不正 set 行参照・exec の \t 入り・ゴミ行は破棄されてここに現れない。
        "--",
        "printf hello",
        "printf world",
        // top.conf の binds: include 順（part → ~ → 循環 b,a → top 自身）。
        "64\t122\t31\t0\tfrom-part",
        "64\t116\t31\t0\tfrom-tilde",
        "64\t98\t31\t0\tfrom-cyc-b",
        "64\t97\t31\t0\tfrom-cyc-a",
        "64\t112\t31\t0\tfrom-top",
        "--",
        "", // top.conf には exec 行が無い
        // top2.conf の binds: 変数 include → ./ による二重 include は visited で
        // スキップ（from-inner が 1 回だけ）→ ../ は包括ファイル基準 → 絶対パス →
        // *.conf は語彙的 1 パスとして無視（from-extra が現れない）。
        "64\t105\t31\t0\tfrom-inner",
        "64\t115\t31\t0\tfrom-sibling",
        "64\t111\t31\t0\tfrom-other",
        "64\t110\t31\t0\tfrom-top2",
        "--",
        "printf from-inner-exec", // include 先の exec も起動対象に載る
        // トップレベルパスの ~ 展開と相対パス。
        "64\t104\t31\t0\tfrom-home",
        "64\t118\t31\t0\tfrom-reltop",
        // bind_lookup。
        "31\t0\tto-code-ok", // (64,120) は exit と to-code-ok の重複 → 後勝ち
        "22\t0",             // (68,120) 修飾完全一致
        "23\t0",             // (65,101) e の保存値そのまま
        "23\t0",             // (65,69)  E=69 は e=101 と対合
        "30\t0",             // (65,99)  c の保存値そのまま
        "30\t0",             // (65,67)  C=67 は c=99 と対合
        "27\t0",             // (65,45) minus の保存値そのまま
        "27\t0",             // (65,95) underscore=95 は minus=45 と対合
        "11\t2",             // (65,64)  @=64 は 2=50 と対合
        "10\t1",             // (64,49)
        "",                  // (65,33)  Shift+! は Mod4+1（mods 64）と修飾不一致
        "29\t0",             // (64,65307)
        "",                  // (8,65307) Alt 系バインドは存在しない
        "31\t0\tto-code-ok", // (66,120) Caps|Mod4+x → (66&77)=64 で Mod4 行に一致
        "23\t0",             // (67,101) Caps|Shift+Mod4+e → (67&77)=65 で一致
        "",                  // 空の binds
        "31\t0\tsecond",     // 同一 combo は最後の行が勝つ
        "",                  // (64,120) dup には無い
        // config_command_encode。
        "23\t0",
        "31\t0\tfoot",
        "", // exec 単独（引数無し）は破棄
        "16\t0",  // move left
        "17\t0",  // move down
        "18\t0",  // move up
        "19\t0",  // move right
        "10\t3",
        "10\t0",  // workspace number 0（クランプは実行側）
        "10\t11", // workspace number 11（クランプは実行側）
        "11\t10",
        "11\t11", // move container to workspace number 11
        "29\t1", // mode "resize"（クォート付き）
        "29\t0", // mode default（クォート省略も可）
        "",     // 語彙外
        "",     // workspace number abc（数字列でない）
        // 修飾名。
        "1",
        "4",
        "4",
        "8",
        "8",
        "64",
        "64",
        "64",
        "0", // Hyper は語彙外 → 0
        // キー名。
        "97",
        "122",
        "48",
        "57",
        "65", // A
        "90", // Z
        "49", // 1
        "56", // 8
        "65293",
        "65307",
        "32",
        "65289",
        "65361",
        "65364",
        "65362",
        "65363",
        "45",
        "95",
        "0", // Mod4 はキー名ではない
        // keysym_shift_pair（対合）。数字段の全対と逆方向。
        "67",    // c
        "99",    // C
        "95",    // minus
        "45",    // underscore
        "33",    // 1 → !
        "64",    // 2 → @
        "35",    // 3 → #
        "36",    // 4 → $
        "37",    // 5 → %
        "94",    // 6 → ^
        "38",    // 7 → &
        "42",    // 8 → *
        "40",    // 9 → (
        "49",    // ! → 1
        "50",    // @ → 2
        "51",    // # → 3
        "52",    // $ → 4
        "53",    // % → 5
        "54",    // ^ → 6
        "55",    // & → 7
        "56",    // * → 8
        "57",    // ( → 9
        "41",    // 0 → )
        "48",    // ) → 0
        "104",   // h は対を持たない → 不変
        "65361", // Left は対を持たない → 不変
        // 変数展開。
        "bindsym Mod4+Return exec foot -e bash",
        "$unknown stays",
        "Mod4+x",
        "$b+x", // config_expand_once は 1 回だけ
        "$s!",  // 自己参照は 1 パス目で安定
        "$x+a", // 相互参照は 8 パスで元へ戻り打ち切り
        "$y+a", // 相互参照の偶奇もう一方
        // パスヘルパー。
        "/a/b",
        ".",
        "/",
        "/a/b/c.conf",
        "/a/b/c.conf", // 末尾の / は崩さない
        "/abs.conf",   // rel が絶対パスならそのまま
        "rel.conf",    // base "." は pad しない
        "/a/c.conf",   // "."/".." の語彙的解消
        "rel/x.conf",  // 相対パスは / を付けない
        "/root.conf",
        &format!("{}/x.conf", home_dir.display()), // ~ 展開
        "/x.conf",                                 // ~ 無しは不変
    ]
    .join("\n")
        + "\n";
    assert_eq!(stdout, expected);
}

/// wm.kz の追加分: classify_mod4_action の新コード 26..30（両 keysym 形式）・
/// レイアウトビット・スクラッチパッド 90% 中央配置・リサイズの伸縮量。
#[test]
fn m17c_wm_tab_scratch_resize_pure_logic() {
    let root = repo_root();
    let wm_kz = root.join("hibiki/wm.kz");
    assert!(wm_kz.exists(), "hibiki/wm.kz not found at {:?}", wm_kz);

    let dir = TempDir::new("wm_m17c_logic");
    let (driver_bin, _src) = compile_kaze_driver(
        dir.path(),
        &format!(
            r#"use "{}"

main() {{
    // classify_mod4_action: M17c の新コード。
    print(classify_mod4_action(64, 119))
    print(classify_mod4_action(64, 114))
    print(classify_mod4_action(64, 45))
    print(classify_mod4_action(65, 45))
    print(classify_mod4_action(65, 95))
    print(classify_mod4_action(65, 67))
    print(classify_mod4_action(65, 99))
    // 既存コードの回帰。
    print(classify_mod4_action(64, 104))
    print(classify_mod4_action(64, 106))
    print(classify_mod4_action(64, 107))
    print(classify_mod4_action(64, 108))
    print(classify_mod4_action(64, 102))
    print(classify_mod4_action(64, 65293))
    print(classify_mod4_action(64, 100))
    print(classify_mod4_action(64, 49))
    print(classify_mod4_action(64, 48))
    print(classify_mod4_action(65, 81))
    print(classify_mod4_action(65, 69))
    print(classify_mod4_action(65, 32))
    print(classify_mod4_action(65, 33))
    print(classify_mod4_action(0, 119))
    print(classify_mod4_action(72, 119))
    print(classify_key_action(8, 65307))

    // レイアウトビット（ワークスペース 1..10 の per-ws 状態）。
    print(layout_is_tabbed(0, 1))
    print(layout_is_tabbed(layout_set_tabbed(0, 1), 1))
    print(layout_is_tabbed(layout_set_tabbed(0, 1), 2))
    print(layout_toggle(0, 3))
    print(layout_toggle(layout_toggle(0, 3), 3))
    print(layout_set_default(layout_set_tabbed(0, 3), 3))
    print(layout_set_tabbed(0, 10))
    print(layout_is_tabbed(layout_set_tabbed(0, 10), 10))
    print(layout_is_tabbed(layout_set_tabbed(0, 10), 9))

    // スクラッチパッド 90% 中央配置。
    print(scratchpad_w(1280))
    print(scratchpad_h(720))
    print(scratchpad_x(0, 1280))
    print(scratchpad_y(0, 720))
    print(scratchpad_x(10, 1280))
    print(scratchpad_y(20, 720))
    print(scratchpad_w(1001))
    print(scratchpad_x(0, 1001))
    print(scratchpad_x(-100, 1280))
    print(scratchpad_y(-50, 720))
    print(scratchpad_w(9))
    print(scratchpad_h(9))
    print(scratchpad_x(5, 9))
    print(scratchpad_y(7, 9))

    // リサイズモードの伸縮量。
    print(resize_delta_w(104))
    print(resize_delta_w(108))
    print(resize_delta_w(65361))
    print(resize_delta_w(65363))
    print(resize_delta_w(106))
    print(resize_delta_w(107))
    print(resize_delta_h(106))
    print(resize_delta_h(107))
    print(resize_delta_h(65364))
    print(resize_delta_h(65362))
    print(resize_delta_h(104))
    print(resize_delta_h(108))

    // 下限 1 は既存 resize_drag_extent を再利用。
    print(resize_drag_extent(1, -10))
    print(resize_drag_extent(1280, 10))
}}
"#,
            wm_kz.display()
        ),
    );

    let stdout = run_kaze_driver(&driver_bin, dir.path(), &[]);
    let expected = [
        // 新コード: 26=layout, 29=resize モード, 28=scratchpad show,
        // 27=move scratchpad, 30=reload。Shift 付きは実機・ctl 両形式。
        "26",
        "29",
        "28",
        "27",
        "27",
        "30",
        "30",
        // 既存コードの回帰。
        "12",
        "13",
        "14",
        "15",
        "20",
        "24",
        "25",
        "10",
        "10",
        "22",
        "23",
        "21",
        "11",
        "0", // Mod4 無し
        "0", // Alt 併用は既定分類から外れる
        "1", // classify_key_action (Alt+Escape) は不変
        // レイアウトビット。
        "false",
        "true",
        "false", // ws1 のタブ状態は ws2 に影響しない
        "4",
        "0",
        "0",
        "512", // ws10 は 1<<9
        "true",
        "false",
        // スクラッチパッド: 1280x720 の 90% 中央 = 1152x648 @(64,36)。
        "1152",
        "648",
        "64",
        "36",
        "74",
        "56",
        "900", // 1001*9/10 の切り捨て
        "50",  // (1001-900)/2 の切り捨て
        "-36", // 負オフセットでも同一式（クランプ無し）
        "-14",
        "8", // 9*9/10 の切り捨て（極小 usable）
        "8",
        "5", // (9-8)/2 = 0 → x は ox のまま
        "7",
        // resize_delta_w: h/Left=-10, l/Right=+10, j/k は 0。
        "-10",
        "10",
        "-10",
        "10",
        "0",
        "0",
        // resize_delta_h: j/Down=+10, k/Up=-10, h/l は 0。
        "10",
        "-10",
        "10",
        "-10",
        "0",
        "0",
        // 下限 1。
        "1",
        "1290",
    ]
    .join("\n")
        + "\n";
    assert_eq!(stdout, expected);
}

// ---- headless 統合（設計 §3・§4 の受け入れ） ----

/// 設定探索順: -c → HIBIKI_CONFIG → 既定 ~/.config/hibiki/config。
/// 不在 -c のフォールバック・HIBIKI_CONFIG 空文字・候補ゼロ起動（reload no-op）・
/// -s との共存まで検査する。各起動は HIBIKI_NO_XWAYLAND=1・HOME 隔離付き（D15）。
/// SIGTERM 終了 0。
#[test]
fn m17c_config_search_order() {
    let rt = TempDir::new("cfg_search");
    let ctl_bin = build_ctl_client(rt.path());

    // (i) HIBIKI_CONFIG 環境変数。
    let marker_env = rt.path().join("marker_env");
    let cfg_env = rt.path().join("cfg_env.conf");
    fs::write(
        &cfg_env,
        format!("exec printf e >> {}", marker_env.display()),
    )
    .expect("write cfg_env.conf");
    {
        let (mut wm, _rx, _wl, _ctl) = spawn_hibiki(
            rt.path(),
            &[("HIBIKI_CONFIG", cfg_env.as_os_str().to_string_lossy().as_ref())],
            &[],
        );
        wait_for_file_content(&marker_env, "e", Duration::from_secs(5));
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }

    // (ii) 既定パス ~/.config/hibiki/config（HOME を隔離ディレクトリへ向ける）。
    let marker_default = rt.path().join("marker_default");
    let home2 = rt.path().join("home2");
    fs::create_dir_all(home2.join(".config/hibiki")).expect("mkdir .config/hibiki");
    fs::write(
        home2.join(".config/hibiki/config"),
        format!("exec printf d >> {}", marker_default.display()),
    )
    .expect("write default config");
    {
        let (mut wm, _rx, _wl, _ctl) = spawn_hibiki(
            rt.path(),
            &[("HOME", home2.as_os_str().to_string_lossy().as_ref())],
            &[],
        );
        wait_for_file_content(&marker_default, "d", Duration::from_secs(5));
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }

    // (iii) -c は HIBIKI_CONFIG と既定パスの両方に優先する。
    //       -s との共存: -s の spawn も -c の exec も 1 回ずつ走る（点検 2-2）。
    let marker_c = rt.path().join("marker_c");
    let marker_env2 = rt.path().join("marker_env2");
    let marker_s = rt.path().join("marker_s");
    let cfg_c = rt.path().join("cfg_c.conf");
    fs::write(
        &cfg_c,
        format!("exec printf c > {}", marker_c.display()),
    )
    .expect("write cfg_c.conf");
    let cfg_env2 = rt.path().join("cfg_env2.conf");
    fs::write(
        &cfg_env2,
        format!("exec printf a2 > {}", marker_env2.display()),
    )
    .expect("write cfg_env2.conf");
    let s_cmd = format!("printf s > {}", marker_s.display());
    {
        let (mut wm, _rx, _wl, _ctl) = spawn_hibiki(
            rt.path(),
            &[
                ("HIBIKI_CONFIG", cfg_env2.as_os_str().to_string_lossy().as_ref()),
                ("HOME", home2.as_os_str().to_string_lossy().as_ref()),
            ],
            &[
                "-c",
                cfg_c.as_os_str().to_string_lossy().as_ref(),
                "-s",
                s_cmd.as_str(),
            ],
        );
        // -c の exec だけが走り、-s の spawn も 1 回だけ走る。
        wait_for_file_content(&marker_c, "c", Duration::from_secs(5));
        wait_for_file_content(&marker_s, "s", Duration::from_secs(5));
        assert_no_file_for(&marker_env2, Duration::from_millis(300));
        // home2 の既定パスも再実行されない（spawn (ii) が "d" を残している）。
        thread::sleep(Duration::from_millis(300));
        let content = fs::read_to_string(&marker_default)
            .unwrap_or_else(|e| panic!("failed to read {:?}: {}", marker_default, e));
        assert_eq!(content, "d", "-c must take precedence over the HOME default path");
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }

    // (iv) -c が不存在なら HIBIKI_CONFIG へフォールバックする（点検 2-2）。
    let marker_env3 = rt.path().join("marker_env3");
    let cfg_env3 = rt.path().join("cfg_env3.conf");
    fs::write(
        &cfg_env3,
        format!("exec printf e3 > {}", marker_env3.display()),
    )
    .expect("write cfg_env3.conf");
    let missing_c = rt.path().join("no_such_config.conf");
    {
        let (mut wm, _rx, _wl, _ctl) = spawn_hibiki(
            rt.path(),
            &[("HIBIKI_CONFIG", cfg_env3.as_os_str().to_string_lossy().as_ref())],
            &["-c", missing_c.as_os_str().to_string_lossy().as_ref()],
        );
        wait_for_file_content(&marker_env3, "e3", Duration::from_secs(5));
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }

    // (v) HIBIKI_CONFIG が空文字列なら既定パスへ進む（点検 2-2）。
    let marker_default2 = rt.path().join("marker_default2");
    let home3 = rt.path().join("home3");
    fs::create_dir_all(home3.join(".config/hibiki")).expect("mkdir home3 .config/hibiki");
    fs::write(
        home3.join(".config/hibiki/config"),
        format!("exec printf d2 > {}", marker_default2.display()),
    )
    .expect("write home3 default config");
    {
        let (mut wm, _rx, _wl, _ctl) = spawn_hibiki(
            rt.path(),
            &[
                ("HIBIKI_CONFIG", ""),
                ("HOME", home3.as_os_str().to_string_lossy().as_ref()),
            ],
            &[],
        );
        wait_for_file_content(&marker_default2, "d2", Duration::from_secs(5));
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }

    // (vi) 候補が 1 個も無い: 設定なしで起動し、既定キーが従来どおり動く。
    //      config_path が空の reload は no-op（点検 2-2）。
    let home4 = rt.path().join("home4");
    fs::create_dir_all(&home4).expect("mkdir home4");
    {
        let (mut wm, wm_rx, _wl, ctl_sock) = spawn_hibiki(
            rt.path(),
            &[
                ("HIBIKI_CONFIG", ""),
                ("HOME", home4.as_os_str().to_string_lossy().as_ref()),
            ],
            &[],
        );
        // 既定の Mod4+Shift+c（reload）も Mod4+w（layout toggle）も普通に通る。
        send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 67", "hibiki: ctl key");
        send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
        assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm without any config");
        send_sigterm(&wm);
        let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
        assert_eq!(status.code(), Some(0));
    }
}

/// 設定ファイルによる exec（起動時 1 回）・bindsym（exec 系・WM アクション全種）・
/// reload（config 経由 action 30 と既定 Mod4+Shift+c の両方）。reload は exec を
/// 再実行せず、探索順をやり直さず config_path だけを使る。設定バインドは既定
/// Mod4 分類を上書きでき、Alt 語彙は config より優先し、Alt 語彙外は受理される。
#[test]
fn m17c_config_exec_bindsym_reload() {
    let rt = TempDir::new("cfg_exec_reload");
    let ctl_bin = build_ctl_client(rt.path());
    let client_bin = build_test_wayland_client(rt.path());

    let exec_count = rt.path().join("exec_count");
    let marker_x = rt.path().join("marker_x");
    let marker_cx = rt.path().join("marker_cx");
    let marker_alt = rt.path().join("marker_alt");
    let marker_y = rt.path().join("marker_y");
    let marker_z = rt.path().join("marker_z");
    let marker_ee = rt.path().join("marker_ee");
    let marker_nt = rt.path().join("marker_nt");
    let marker_envt = rt.path().join("marker_envt");
    let config = rt.path().join("config.conf");
    let env_config = rt.path().join("env_config.conf");

    // reload の探索順再実行を引っ掛けるための証人（本来は一度も読まれない）。
    fs::write(
        &env_config,
        format!(
            "set $mod Mod4\nbindsym $mod+t exec printf envt > {}\n",
            marker_envt.display()
        ),
    )
    .expect("write env_config.conf");

    // v1: exec 系バインド + reload + WM アクション全種（点検 2-2: exec 以外の
    // 設定バインドが perform_wm_action へ届く経路を実動で固定する）。
    let v1 = format!(
        concat!(
            "set $mod Mod4\n",
            "exec printf e >> {}\n",
            "bindsym $mod+x exec printf x > {}\n",
            "bindsym $mod+Ctrl+x exec printf cx > {}\n",
            "bindsym Mod1+n exec printf alt > {}\n",
            "bindsym $mod+g reload\n",
            "bindsym $mod+Ctrl+h move left\n",
            "bindsym $mod+Ctrl+l focus right\n",
            "bindsym $mod+Ctrl+f fullscreen\n",
            "bindsym $mod+Ctrl+space floating toggle\n",
            "bindsym $mod+Ctrl+t layout tabbed\n",
            "bindsym $mod+Ctrl+b layout default\n",
            "bindsym $mod+Ctrl+d mode \"default\"\n",
            "bindsym $mod+Ctrl+r mode \"resize\"\n",
            "bindsym $mod+Ctrl+2 move container to workspace number 2\n",
            "bindsym $mod+Ctrl+3 workspace number 3\n",
            "bindsym $mod+Ctrl+1 workspace number 1\n",
            "bindsym $mod+Ctrl+u workspace number 2\n",
            "bindsym $mod+Ctrl+i workspace number 0\n",
            "bindsym $mod+Ctrl+o workspace number 11\n",
            "bindsym $mod+Ctrl+p move container to workspace number 10\n",
            "bindsym $mod+Ctrl+y move container to workspace number 0\n",
            "bindsym $mod+Ctrl+minus move scratchpad\n",
            "bindsym $mod+Ctrl+m scratchpad show\n",
            "bindsym $mod+Ctrl+q kill\n"
        ),
        exec_count.display(),
        marker_x.display(),
        marker_cx.display(),
        marker_alt.display(),
    );
    fs::write(&config, &v1).expect("write config v1");

    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(
        rt.path(),
        &[("HIBIKI_CONFIG", env_config.as_os_str().to_string_lossy().as_ref())],
        &["-c", config.as_os_str().to_string_lossy().as_ref()],
    );

    // exec は起動時に 1 回だけ（>> なので 2 回目は "ee" になる）。
    wait_for_file_content(&exec_count, "e", Duration::from_secs(5));

    // ---- フェーズ B: 設定バインドだけで WM アクション全種を実行 ----
    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    let (mut c2, c2_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c2_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    // B1: move left（設定バインド 16。既定 classify は 12 だが bind が上書き）。
    // swap で幾何だけ入れ替わる（サイズ不変なので configure は無い）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 104", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "focused should stay on c2 after the swap:\n{}",
        info.join("\n")
    );

    // B2: focus right → c1 へ。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 108", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "config focus right should move focus to c1:\n{}",
        info.join("\n")
    );

    // B3: fullscreen on/off。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 102", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1280 720", c1_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 102", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );

    // B4: floating toggle on/off。float 中は c2 がソロタイルへ。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 32", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while c1 floats");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 640 0 640 720", c1_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 32", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 back to tile");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );

    // B5/B6: layout tabbed（arg 0）と layout default（arg 1）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 116", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 98", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c2_id)
    );

    // B7: mode "default"（action 29 arg 0）は通常モードでは行を出さない
    // （wm_set_resize_mode の同一状態 no-op）。
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 68 100");
    assert_eq!(
        lines,
        vec!["hibiki: ctl key".to_string()],
        "mode \"default\" in the normal mode must not emit any line"
    );

    // B8/B9: mode "resize" 突入・Return 解除（mode 行はエコーより前。D11）。
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 68 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    // B10: move container to workspace number 2（c1 が ws2 へ退き、c2 がソロへ）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 50", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 moved to ws2");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "focus should fall to c2 after moving c1:\n{}",
        info.join("\n")
    );

    // B11/B12: workspace number 3（空 ws）→ focused 0 → workspace number 1 で戻る。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 51", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == "hibiki: focused 0"),
        "switching to an empty workspace should clear focus:\n{}",
        info.join("\n")
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 49", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "switching back to ws1 should focus c2:\n{}",
        info.join("\n")
    );

    // B13: move scratchpad → c2 退避（幾何保存・フォーカスは空へ）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 45", "hibiki: ctl key");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 while hidden");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id),
        "the hidden scratchpad must keep its saved geometry"
    );
    assert!(
        info.iter().any(|l| l == "hibiki: focused 0"),
        "hiding the last visible view should clear focus:\n{}",
        info.join("\n")
    );

    // B14: scratchpad show → 90% 中央へフローティング表示。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 109", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1152 648");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!(
            "hibiki: view {} ws 1 float 1 fullscreen 0 geom 64 36 1152 648",
            c2_id
        )
    );

    // B15: kill → c2 を閉じる。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 113", "hibiki: ctl key");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c2_id)
    });
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        !info.iter().any(|l| l.starts_with(&format!("hibiki: view {} ", c2_id))),
        "c2 must be gone after the config kill:\n{}",
        info.join("\n")
    );

    // B16: workspace number 2 → c1 が見える（ソロタイルへ再 configure）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 117", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "c1 should take focus on ws2:\n{}",
        info.join("\n")
    );

    // B17: move container to workspace number 10 → c1 は ws10・不可視。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 112", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 10 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // B18: workspace number 11 → 10 へクランプ（クランプ無しなら空 ws で focused 0）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 111", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on clamped ws switch");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 10 float 0 fullscreen 0 geom 0 0 1280 720", c1_id),
        "workspace number 11 must clamp to 10"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "the clamped switch to ws10 should focus c1:\n{}",
        info.join("\n")
    );

    // B19: workspace number 0 は n!=0 ガードで何もしない（フォーカス不変）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 105", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "workspace number 0 must be a no-op (focus unchanged):\n{}",
        info.join("\n")
    );

    // B20: move container to workspace number 0 → 1 へクランプ。
    // （フォーカス中 view が現在 ws を去ると count=0 で clear focus。既存契約。）
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 121", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id),
        "move container to workspace number 0 must clamp to 1"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused 0")),
        "the moved-away view should leave the current ws without a focus target:\n{}",
        info.join("\n")
    );

    // B21: workspace number 1 → c1 へ戻る。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 49", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "c1 should stay focused on ws1:\n{}",
        info.join("\n")
    );

    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c1_id)
    });

    // ---- フェーズ A: exec 系 bindsym・reload・上書き・Alt 語彙 ----
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 120", "hibiki: ctl key");
    wait_for_file_content(&marker_x, "x", Duration::from_secs(5));
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 68 120", "hibiki: ctl key");
    wait_for_file_content(&marker_cx, "cx", Duration::from_secs(5));
    // Alt 語彙外の combo は bind_lookup が受理する（D2）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 8 110", "hibiki: ctl key");
    wait_for_file_content(&marker_alt, "alt", Duration::from_secs(5));

    // v2 へ書き換え（x/cx/alt と WM アクション系を外し y を足す。exec 行は同一）。
    let v2 = format!(
        "set $mod Mod4\nexec printf e >> {}\nbindsym $mod+g reload\nbindsym $mod+y exec printf y > {}\n",
        exec_count.display(),
        marker_y.display()
    );
    fs::write(&config, &v2).expect("write config v2");

    // 設定バインドの reload（action 30 を config 経由で実行）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 103", "hibiki: ctl key");
    // exec は再実行されない（fork 遅延を含めて 500ms の据え置き検査。点検 1-9）。
    assert_file_content_stable(&exec_count, "e", Duration::from_millis(500));
    // 旧バインドは消えた。
    fs::remove_file(&marker_x).expect("remove marker_x");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 120", "hibiki: ctl key");
    assert_no_file_for(&marker_x, Duration::from_millis(300));
    // 新バインドが効いている。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 121", "hibiki: ctl key");
    wait_for_file_content(&marker_y, "y", Duration::from_secs(5));

    // v3 へ書き換え（y→z、既定終了キーの上書き、Alt 語彙の到達不能証人）。
    let v3 = format!(
        concat!(
            "set $mod Mod4\n",
            "exec printf e >> {}\n",
            "bindsym $mod+g reload\n",
            "bindsym $mod+z exec printf z > {}\n",
            "bindsym $mod+Shift+e exec printf ee > {}\n",
            "bindsym Mod1+Tab exec printf nt > {}\n"
        ),
        exec_count.display(),
        marker_z.display(),
        marker_ee.display(),
        marker_nt.display(),
    );
    fs::write(&config, &v3).expect("write config v3");

    // 既定 Mod4+Shift+c（classify 30。実機形式 keysym 67）での reload。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 67", "hibiki: ctl key");
    assert_file_content_stable(&exec_count, "e", Duration::from_millis(500));
    fs::remove_file(&marker_y).expect("remove marker_y");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 121", "hibiki: ctl key");
    assert_no_file_for(&marker_y, Duration::from_millis(300));
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 122", "hibiki: ctl key");
    wait_for_file_content(&marker_z, "z", Duration::from_secs(5));

    // Alt 語彙（Tab）は config バインドより既定 Alt 分類が勝つ（D2）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 8 65289", "hibiki: ctl key");
    assert_no_file_for(&marker_nt, Duration::from_millis(300));

    // 既定 Mod4+Shift+E が設定バインドで上書きされている: 終了しない。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    wait_for_file_content(&marker_ee, "ee", Duration::from_secs(5));
    thread::sleep(Duration::from_millis(500));
    assert!(
        wm.try_wait().expect("try wait failed").is_none(),
        "Mod4+Shift+E must be overridden by the config bind; hibiki must stay alive"
    );

    // 設定ファイルを消して reload: 探索順はやり直さず config_path だけを見る。
    // 誤って再探索すると HIBIKI_CONFIG の env_config が読まれて $mod+t が生きる。
    fs::remove_file(&config).expect("remove config");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 67", "hibiki: ctl key");
    assert_file_content_stable(&exec_count, "e", Duration::from_millis(500));
    fs::remove_file(&marker_z).expect("remove marker_z");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 122", "hibiki: ctl key");
    assert_no_file_for(&marker_z, Duration::from_millis(300));
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 116", "hibiki: ctl key");
    assert_no_file_for(&marker_envt, Duration::from_millis(300));

    // ファイル消滅後の reload で既定へ戻る: Mod4+Shift+E が終了 0 を担う。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
    // exec は最後まで 1 回だけ。
    let count = fs::read_to_string(&exec_count)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", exec_count, e));
    assert_eq!(count, "e", "exec lines must run exactly once at startup");
}

/// タブレイアウト: Mod4+w で現在ワークスペースが usable 全体の 1 枚に、
/// Mod4+h/l（矢印）でフォーカス中 view の切替、状態はワークスペースごと。
#[test]
fn m17c_tab_layout_toggle() {
    let rt = TempDir::new("tab_layout");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[], &[]);

    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    let (mut c2, c2_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c2_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    // Mod4+w → タブ: 両方 usable 全体。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "focused should stay on c2 after layout toggle:\n{}",
        info.join("\n")
    );

    // Mod4+h → 次のタブ（既存フォーカス移動の再利用）。幾何は不変。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 104", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "Mod4+h should switch to the other tab:\n{}",
        info.join("\n")
    );
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 during tab focus");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 during tab focus");

    // Mod4+Right → 折り返してもう一方へ。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 65363", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "Mod4+Right should wrap to the other tab:\n{}",
        info.join("\n")
    );

    // ---- フルスクリーンはタブより優先（工程 02 点検 2-3） ----
    // タブモードでフルスクリーン: 幅は usable == 出力なので configure は無い。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on fullscreen in tab mode");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on fullscreen in tab mode");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1280 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // タブ→タイルへ戻してもフルスクリーン view は出力全体のまま
    // （フルスクリーン分岐がタブ/タイル分岐より優先する証明。タブやタイルの
    // 矩形へ再配置されたらここで configure が飛ぶ）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 fullscreen stays output-wide");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1280 720", c2_id),
        "fullscreen must keep precedence over the layout branches"
    );

    // タイル→タブへ戻してフルスクリーン解除: 幾何は保存値（タブ矩形）へ戻る。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on tab re-entry");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on fullscreen off");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on fullscreen off");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id)
    );

    // ---- フローティング view はタブ矩形に巻き込まれない（工程 02 点検 2-3） ----
    // c2 をフローティング化 → 1 枚タブの c1 は usable 全体のまま。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on c2 float");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on float");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1280 720", c2_id)
    );

    // ドラッグで c2 を (100,50) へずらす（幾何をタブ矩形から逸らせる）。
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 64 700 300",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 800 350",
        "hibiki: ctl mouse-motion",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 64 800 350",
        "hibiki: ctl mouse-release",
    );
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 100 50 1280 720", c2_id)
    );

    // タブモード中の新規 map は usable 全体でフォーカス、既存 2 枚は静穏。
    // c2 はフローティングなのでタブの再 retile に巻き込まれない（geom 100 50 不変）。
    let (mut c3, c3_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c3_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c3_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while c3 maps in tab mode");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 while c3 maps (must keep floating geom)");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c3_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c3_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 100 50 1280 720", c2_id),
        "floating view must not be pulled into the tab rectangle"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c3_id)),
        "new tab should take focus:\n{}",
        info.join("\n")
    );

    // c3 を閉じると残り先頭へフォーカス、幾何は不変。
    let _ = c3.kill();
    let _ = wait_with_timeout(&mut c3, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c3_id)
    });
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 after c3 close");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 after c3 close");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "focus should fall back to the first tab:\n{}",
        info.join("\n")
    );

    // c2 をクリックしてフォーカスし、floating toggle でタブへ戻す。
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 0 700 300",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 0 700 300",
        "hibiki: ctl mouse-release",
    );
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "click should focus the floating c2:\n{}",
        info.join("\n")
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on c2 unfloat");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on unfloat");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id),
        "unfloating the dragged view must snap it back to the tab rectangle"
    );

    // per-workspace: ws2 でトグルしても ws1 はタブのまま。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on switch to ws2");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on switch to ws2");
    // ws2（view 無し）で Mod4+w。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
    // ws1 へ戻る: グローバルビットなら 640x720 へ再 configure されてしまう。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 after round trip (must stay tab)");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 after round trip (must stay tab)");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id),
        "ws1 must still be tabbed after toggling ws2"
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c2_id),
        "ws1 must still be tabbed after toggling ws2"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "focus should be the first view of ws1:\n{}",
        info.join("\n")
    );

    // もう一度 Mod4+w → タイルへ戻る。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 119", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id)
    );

    let _ = c1.kill();
    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// スクラッチパッド: Mod4+Shift+minus（実機形式 95）で退避、Mod4+minus で
/// 90% 中央フローティング表示 ⇔ 再非表示のトグル。退避中は ws 切替で静穏、
/// 別ワークスペースでの表示・現在 ws への移動、非フォーカス中の hide は
/// フォーカスを動かさない、floating toggle での通常管理復帰、複数枚退避の
/// 最後勝ち、退避中 view のヒット除外、破棄時の対象リセット。
#[test]
fn m17c_scratchpad_hide_show_toggle() {
    let rt = TempDir::new("scratchpad");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[], &[]);

    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    let (mut c2, c2_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c2_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    // Mod4+Shift+minus（実機 keysym 95）→ c2 を退避。c1 が単独タイルへ。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 while hidden");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    // 退避中 view は既存行形式のまま載る（ws・幾何は退避時の値を保存）。
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "focus should fall back to c1 after hiding c2:\n{}",
        info.join("\n")
    );

    // 退避中 view のヒット除外（工程 02 点検 2-4）: c2 の保存幾何上を
    // Mod4+左クリックしても auto-float するのは可視の c1 だけ。
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 64 900 300",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 64 900 300",
        "hibiki: ctl mouse-release",
    );
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1280 720", c1_id),
        "the click must hit the visible c1, not the hidden c2"
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id),
        "the hidden c2 must stay untouched by the click"
    );
    // c1 を通常タイルへ戻す。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 back to tile");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // 退避中のままワークスペースを往復しても configure は飛ばない（点検 1-5）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on ws2 while c2 hidden");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on ws2 while hidden");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 back on ws1 while c2 hidden");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 back on ws1 while hidden");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id),
        "the hidden c2 must keep its saved line across ws switches"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "focus should stay on c1:\n{}",
        info.join("\n")
    );

    // 別ワークスペースで scratchpad show すると現在 ws へ移動して表示（点検 2-4）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1152 648");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while c2 shows on ws2");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!(
            "hibiki: view {} ws 2 float 1 fullscreen 0 geom 64 36 1152 648",
            c2_id
        ),
        "scratchpad show must move the view to the current workspace"
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "shown scratchpad should take focus:\n{}",
        info.join("\n")
    );

    // ws1 へ戻る（c2 は ws2 表示中のためこちらからは見えない）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 back on ws1");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 stays on ws2");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "focus should be back on c1:\n{}",
        info.join("\n")
    );

    // フォーカスが scratch でないときの hide: フォーカスは動かない（点検 2-4）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 re-hidden from ws1");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "hiding a non-focused scratchpad must not move focus:\n{}",
        info.join("\n")
    );

    // 再表示: 現在 ws（ws1）へ移動して 90% 中央へ。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1152 648");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!(
            "hibiki: view {} ws 1 float 1 fullscreen 0 geom 64 36 1152 648",
            c2_id
        )
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c2_id)),
        "re-shown scratchpad should take focus:\n{}",
        info.join("\n")
    );

    // ユーザーがドラッグで縮める（表示のたびに 90% 中央へ戻ることの対比用）。
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 273 64 700 400",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 650 350",
        "hibiki: ctl mouse-motion",
    );
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1102 598");
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 273 64 650 350",
        "hibiki: ctl mouse-release",
    );

    // Mod4+minus → 再非表示（幾何保存・静穏）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 while re-hidden");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!(
            "hibiki: view {} ws 1 float 1 fullscreen 0 geom 64 36 1102 598",
            c2_id
        )
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "hiding the focused scratchpad should pass focus to c1:\n{}",
        info.join("\n")
    );

    // Mod4+minus → 再表示: 90% 中央へ再配置される。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1152 648");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!(
            "hibiki: view {} ws 1 float 1 fullscreen 0 geom 64 36 1152 648",
            c2_id
        )
    );

    // 表示中に floating toggle → slot 26 が 0 へ戻り通常タイルへ復帰（D9）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id),
        "floating toggle on a shown scratchpad must return it to tiling"
    );

    // 複数枚退避: scratch_view は最後に退避した 1 枚を指す（D7。点検 2-4）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused 0")),
        "hiding the last visible view should clear focus:\n{}",
        info.join("\n")
    );
    // Mod4+minus は最後の 1 枚（c1）を表示し、先に退避した c2 は隠れたまま。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1152 648");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!(
            "hibiki: view {} ws 1 float 1 fullscreen 0 geom 64 36 1152 648",
            c1_id
        ),
        "scratchpad show must present the last hidden view"
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id),
        "the earlier hidden view must stay hidden"
    );
    // もう一度隠す（フォーカスは空へ）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 hidden again");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused 0")),
        "focus should be cleared again:\n{}",
        info.join("\n")
    );

    // 退避中に破棄 → 対象リセット。以後の Mod4+minus は何もしない。
    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c1_id)
    });
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm after stale scratchpad show");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        !info.iter().any(|l| l.starts_with(&format!("hibiki: view {} ", c1_id))),
        "c1 must be gone after destroy"
    );

    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c2_id)
    });

    // view が無い状態の move scratchpad / scratchpad show は no-op（点検 2-4）。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 45", "hibiki: ctl key");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "wm after empty scratchpad ops");

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

/// リサイズモード: Mod4+r で突入（hibiki: mode resize 行）→ h/j/k/l と矢印で
/// フローティング view を 10px 伸縮 → Return/Escape（修飾無視）で解除。
/// 非フローティング・対象無しは no-op（configure も info 幾何も不変）、
/// 幅・高さの下限は 1。
#[test]
fn m17c_resize_mode_grow_shrink_exit() {
    let rt = TempDir::new("resize_mode");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[], &[]);

    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    // フローティング化（Mod4+Shift+Space）。幾何は 1280x720 のまま。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // Mod4+r でリサイズモード突入。mode 行はエコー（hibiki: ctl key）より前に出る。
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    // モード中の Mod4+r はモード分岐が消費する（認識できないキーと同じ扱い）。
    // mode 行の重複は出ない。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114", "hibiki: ctl key");
    assert_no_line_for(&wm_rx, Duration::from_millis(250), "duplicate mode line");

    // h/j/k/l で幅・高さを 10px 伸縮。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 108", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1290 720");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 104", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 106", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 730");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 107", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    // 矢印キーも同じ伸縮。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65363", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1290 720");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65361", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65364", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 730");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65362", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    // Return で解除 → 以後の l は何もしない（幾何も不変）。
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 108", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(300), "c1 after leaving resize mode");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1280 720", c1_id)
    );

    // Escape でも解除できる（修飾無視: Alt+Escape でも抜ける。点検 2-5）。
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 8 65307");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ],
        "Alt+Escape must also leave the resize mode (modifier ignored)"
    );

    // 非フローティング（タイル）のフォーカス中は no-op: configure も info 幾何も不変。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id)
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 108", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(300), "c1 while tiled in resize mode");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 1280 720", c1_id),
        "resize on a tiled view must not touch geometry"
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    // 高さの下限 1（点検 2-5）: 下ドラッグで高さ 1 までクランプし、k でも 1 のまま。
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 273 64 600 300",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 600 -1000",
        "hibiki: ctl mouse-motion",
    );
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 1");
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 273 64 600 -1000",
        "hibiki: ctl mouse-release",
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 107", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(300), "c1 at height floor");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1280 1", c1_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 106", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 11");
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    // 幅の下限 1: 左ドラッグで幅 1 までクランプし、h でも 1 のまま。
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 273 64 600 5",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion -1000 5",
        "hibiki: ctl mouse-motion",
    );
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1 11");
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 273 64 -1000 5",
        "hibiki: ctl mouse-release",
    );
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 104", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(300), "c1 at width floor");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 1 11", c1_id)
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 108", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 11 11");
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    // 対象が無い（view 無し）でもモードは機能し no-op で済む（点検 2-5）。
    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c1_id)
    });
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 64 114");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode resize".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 0 108", "hibiki: ctl key");
    let lines = send_ctl_collect(&ctl_bin, &ctl_sock, &wm_rx, "key 0 65293");
    assert_eq!(
        lines,
        vec![
            "hibiki: mode default".to_string(),
            "hibiki: ctl key".to_string()
        ]
    );

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}
