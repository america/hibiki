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
            "kaze_m17a_test_{}_{}_{}",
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

fn spawn_hibiki(rt: &Path, extra_envs: &[(&str, &str)]) -> (Child, mpsc::Receiver<String>, String, String) {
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

#[test]
fn m17a_wm_mod4_key_and_workspace_logic() {
    let root = repo_root();
    let wm_kz = root.join("hibiki/wm.kz");
    assert!(wm_kz.exists(), "hibiki/wm.kz not found at {:?}", wm_kz);

    let dir = TempDir::new("wm_mod4_logic");
    let test_src = dir.path().join("driver.kz");
    let test_bin = dir.path().join("driver_bin");
    fs::write(
        &test_src,
        format!(
            r#"use "{}"

main() {{
    // classify_mod4_action
    print(classify_mod4_action(0, 65293))
    print(classify_mod4_action(64, 65293))
    print(classify_mod4_action(64, 100))
    print(classify_mod4_action(64, 102))
    print(classify_mod4_action(64, 104))
    print(classify_mod4_action(64, 106))
    print(classify_mod4_action(64, 107))
    print(classify_mod4_action(64, 108))
    print(classify_mod4_action(64, 65361))
    print(classify_mod4_action(64, 65364))
    print(classify_mod4_action(64, 65362))
    print(classify_mod4_action(64, 65363))
    print(classify_mod4_action(64, 49))
    print(classify_mod4_action(64, 48))
    print(classify_mod4_action(64, 57))
    print(classify_mod4_action(65, 81))
    print(classify_mod4_action(65, 69))
    print(classify_mod4_action(65, 72))
    print(classify_mod4_action(65, 74))
    print(classify_mod4_action(65, 75))
    print(classify_mod4_action(65, 76))
    print(classify_mod4_action(65, 65361))
    print(classify_mod4_action(65, 65363))
    print(classify_mod4_action(65, 32))
    print(classify_mod4_action(65, 33))
    print(classify_mod4_action(65, 41))
    print(classify_mod4_action(65, 94))
    print(classify_mod4_action(64, 97))
    print(classify_mod4_action(72, 65307))

    // classify_key_action compatibility
    print(classify_key_action(8, 65307))
    print(classify_key_action(8, 65293))
    print(classify_key_action(72, 65307))
    print(classify_key_action(64, 65307))

    // workspace_of_keysym
    print(workspace_of_keysym(49))
    print(workspace_of_keysym(50))
    print(workspace_of_keysym(57))
    print(workspace_of_keysym(48))
    print(workspace_of_keysym(33))
    print(workspace_of_keysym(64))
    print(workspace_of_keysym(94))
    print(workspace_of_keysym(40))
    print(workspace_of_keysym(41))
    print(workspace_of_keysym(97))
    print(workspace_of_keysym(32))

    // move_delta
    print(move_delta(12))
    print(move_delta(15))
    print(move_delta(13))
    print(move_delta(14))
    print(move_delta(16))
    print(move_delta(19))
    print(move_delta(17))
    print(move_delta(18))
    print(move_delta(10))

    // focus_move_index
    print(focus_move_index(0, 3, -1))
    print(focus_move_index(2, 3, 1))
    print(focus_move_index(1, 3, -1))
    print(focus_move_index(4, 8, 1))
    print(focus_move_index(0, 0, 1))

    // swap_move_index
    print(swap_move_index(0, 3, -1))
    print(swap_move_index(2, 3, 1))
    print(swap_move_index(1, 3, 1))
    print(swap_move_index(1, 3, -1))
    print(swap_move_index(0, 1, 1))

    // move_drag_position
    print(move_drag_position(100, 40))
    print(move_drag_position(50, -80))

    // resize_drag_extent
    print(resize_drag_extent(600, 100))
    print(resize_drag_extent(720, 120))
    print(resize_drag_extent(10, -50))
    print(resize_drag_extent(1, -10))
}}
"#,
            wm_kz.display()
        ),
    )
    .expect("write driver.kz");

    let compile = Command::new(kaze_bin())
        .arg(&test_src)
        .arg("-o")
        .arg(&test_bin)
        .output()
        .expect("compile driver.kz");
    assert!(
        compile.status.success(),
        "compile failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    let run = Command::new(&test_bin).output().expect("run driver_bin");
    assert_eq!(run.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&run.stdout);
    let expected = [
        // classify_mod4_action (29)
        "0", "24", "25", "20", "12", "13", "14", "15", "12", "13", "14", "15",
        "10", "10", "10", "22", "23", "16", "17", "18", "19", "16", "19", "21",
        "11", "11", "11", "0", "0",
        // classify_key_action (4)
        "1", "4", "1", "0",
        // workspace_of_keysym (11)
        "1", "2", "9", "10", "1", "2", "6", "9", "10", "0", "0",
        // move_delta (9)
        "-1", "1", "0", "0", "-1", "1", "0", "0", "0",
        // focus_move_index (5)
        "2", "0", "0", "5", "-1",
        // swap_move_index (5)
        "-1", "-1", "2", "0", "-1",
        // move_drag_position (2)
        "140", "-30",
        // resize_drag_extent (4)
        "700", "840", "1", "1",
    ]
    .join("\n")
        + "\n";
    assert_eq!(stdout, expected);
}

#[test]
fn m17a_ctl_socket_startup_and_exit() {
    let rt = TempDir::new("ctl_startup");
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, _wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

    let expected_path = rt.path().join(format!("hibiki-ctl.{}", wm.id()));
    assert_eq!(Path::new(&ctl_sock), expected_path.as_path());
    assert!(
        expected_path.exists(),
        "ctl socket {:?} not found",
        expected_path
    );

    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == "hibiki: focused 0"),
        "expected 'hibiki: focused 0' in:\n{}",
        info.join("\n")
    );

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0), "expected clean exit 0 on Mod4+Shift+E");
}

#[test]
fn m17a_workspace_switch_move_and_retiling() {
    let rt = TempDir::new("ws_switch_move");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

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

    // Switch to ws2 (Mod4+2)
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 on switch to ws2");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 on switch to ws2");

    // Spawn c3 on ws2 -> solo 1280x720, c1/c2 stay quiet
    let (mut c3, c3_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c3_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c3_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    assert_no_line_for(&c1_rx, Duration::from_millis(250), "c1 while c3 maps on ws2");
    assert_no_line_for(&c2_rx, Duration::from_millis(250), "c2 while c3 maps on ws2");

    // Move c3 to ws1 (Mod4+Shift+!) then switch to ws1 (Mod4+1)
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 33", "hibiki: ctl key");
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");

    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 426 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 427 720");
    wait_for_line(&c3_rx, Duration::from_secs(5), |l| l == "configured 427 720");

    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 426 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 426 0 427 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c3_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 853 0 427 720", c3_id)
    );

    // Kill c1 -> c2 and c3 retile to 640x720
    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c1_id)
    });
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c3_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    let _ = c2.kill();
    let _ = c3.kill();
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));
    let _ = wait_with_timeout(&mut c3, Duration::from_secs(5));

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m17a_fullscreen_floating_swap_and_focus() {
    let rt = TempDir::new("fs_float_swap");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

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

    // Fullscreen on (Mod4+f) for focused c2
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1280 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c1_id)
    );

    // Fullscreen off (Mod4+f)
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id)
    );

    // Floating on (Mod4+Shift+Space) for c2 -> c1 becomes solo 1280x720
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 640 0 640 720", c2_id)
    );

    // Floating off (Mod4+Shift+Space) -> c1 returns to 640x720
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 32", "hibiki: ctl key");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c1_id)
    );
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c2_id)
    );

    // Swap left (Mod4+Shift+H) for focused c2 -> c2 moves to x=0, c1 to x=640
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 72", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 0 640 720", c2_id)
    );
    assert_eq!(
        find_view_line(&info, c1_id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 640 0 640 720", c1_id)
    );

    // Focus left (Mod4+h) from index 0 wraps to c1
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 104", "hibiki: ctl key");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert!(
        info.iter().any(|l| l == &format!("hibiki: focused {}", c1_id)),
        "expected focused {} in:\n{}",
        c1_id,
        info.join("\n")
    );

    let _ = c1.kill();
    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m17a_mouse_drag_move_resize_clamp() {
    let rt = TempDir::new("mouse_drag");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(rt.path(), &[]);

    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let _c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    let (mut c2, c2_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c2_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    // Mod4+Left press inside c2 (x=700, y=300) -> auto-float c2, c1 retiles to 1280x720
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 272 64 700 300",
        "hibiki: ctl mouse-press",
    );
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 640 0 640 720", c2_id)
    );

    // Move drag (+200, +80) -> geom 840 80 640 720
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 900 380",
        "hibiki: ctl mouse-motion",
    );
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 840 80 640 720", c2_id)
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 272 64 900 380",
        "hibiki: ctl mouse-release",
    );

    // Mod4+Right resize (+100, +120) -> 740x840
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 273 64 900 380",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 1000 500",
        "hibiki: ctl mouse-motion",
    );
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 740 840");
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 273 64 1000 500",
        "hibiki: ctl mouse-release",
    );

    // Mod4+Right resize clamp (dx=-1000 -> width clamps to 1, height stays 840)
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-press 273 64 1000 500",
        "hibiki: ctl mouse-press",
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-motion 0 500",
        "hibiki: ctl mouse-motion",
    );
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1 840");
    let info = query_info(&ctl_bin, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, c2_id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 840 80 1 840", c2_id)
    );
    send_ctl_and_wait(
        &ctl_bin,
        &ctl_sock,
        &wm_rx,
        "mouse-release 273 64 0 500",
        "hibiki: ctl mouse-release",
    );

    let _ = c1.kill();
    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m17a_ctl_spawn_and_close() {
    let rt = TempDir::new("spawn_close");
    let client_bin = build_test_wayland_client(rt.path());
    let ctl_bin = build_ctl_client(rt.path());
    let term_marker = rt.path().join("term_marker");
    let menu_marker = rt.path().join("menu_marker");
    let term_cmd = format!("printf t > {}", term_marker.display());
    let menu_cmd = format!("printf m > {}", menu_marker.display());

    let (mut wm, wm_rx, wl_sock, ctl_sock) = spawn_hibiki(
        rt.path(),
        &[("HIBIKI_TERM", &term_cmd), ("HIBIKI_MENU", &menu_cmd)],
    );

    // Mod4+Return -> term_marker
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 65293", "hibiki: ctl key");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(s) = fs::read_to_string(&term_marker) {
            if s == "t" {
                break;
            }
        }
        assert!(Instant::now() < deadline, "term_marker did not appear");
        thread::sleep(Duration::from_millis(25));
    }

    // Mod4+d -> menu_marker
    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 64 100", "hibiki: ctl key");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(s) = fs::read_to_string(&menu_marker) {
            if s == "m" {
                break;
            }
        }
        assert!(Instant::now() < deadline, "menu_marker did not appear");
        thread::sleep(Duration::from_millis(25));
    }

    // Spawn client -> Mod4+Shift+Q -> unmap + client exits 0
    let (mut c1, c1_rx) = spawn_client(&client_bin, rt.path(), &wl_sock);
    let c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 81", "hibiki: ctl key");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l == format!("hibiki: unmap {}", c1_id)
    });
    let c1_status = wait_with_timeout(&mut c1, Duration::from_secs(5));
    assert_eq!(c1_status.code(), Some(0), "expected client to exit 0 on close");

    send_ctl_and_wait(&ctl_bin, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}
