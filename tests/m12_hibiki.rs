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
            "kaze_m12_test_{}_{}_{}",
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

#[test]
fn m12_hibiki_builds_with_kaze() {
    let bin = ensure_hibiki_built();
    let ldd = Command::new("ldd")
        .arg(bin)
        .output()
        .expect("failed to run ldd");
    assert!(ldd.status.success(), "ldd failed");
    let text = String::from_utf8_lossy(&ldd.stdout);
    assert!(
        text.contains("libwlroots"),
        "expected hibiki to link libwlroots, ldd output:\n{}",
        text
    );
    assert!(
        text.contains("libwayland-server"),
        "expected hibiki to link libwayland-server, ldd output:\n{}",
        text
    );
}

#[test]
fn m12_hibiki_wm_logic_tiling_and_keys() {
    let root = repo_root();
    let wm_kz = root.join("hibiki/wm.kz");
    assert!(wm_kz.exists(), "hibiki/wm.kz not found at {:?}", wm_kz);

    let dir = TempDir::new("wm_logic");
    let test_src = dir.path().join("driver.kz");
    let test_bin = dir.path().join("driver_bin");
    fs::write(
        &test_src,
        format!(
            r#"use "{}"

main() {{
    // 1 window on 1280x720
    print(tile_x(0, 1, 1280))
    print(tile_y(0, 1, 720))
    print(tile_w(0, 1, 1280))
    print(tile_h(0, 1, 720))

    // 2 windows on 1280x720
    print(tile_x(0, 2, 1280))
    print(tile_w(0, 2, 1280))
    print(tile_x(1, 2, 1280))
    print(tile_w(1, 2, 1280))

    // 3 windows on 1000x600 (last absorbs remainder)
    x0 = tile_x(0, 3, 1000)
    w0 = tile_w(0, 3, 1000)
    x1 = tile_x(1, 3, 1000)
    w1 = tile_w(1, 3, 1000)
    x2 = tile_x(2, 3, 1000)
    w2 = tile_w(2, 3, 1000)
    print(x0 == 0 and x1 == x0 + w0 and x2 == x1 + w1 and x2 + w2 == 1000)

    // Keybindings (Alt = 8)
    print(classify_key_action(8, 65307))
    print(classify_key_action(8, 65289))
    print(classify_key_action(8, 65470))
    print(classify_key_action(8, 113))
    print(classify_key_action(8, 65293))
    print(classify_key_action(0, 65307))
    print(classify_key_action(8, 97))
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
    assert_eq!(
        stdout,
        "0\n0\n1280\n720\n0\n640\n640\n640\ntrue\n1\n2\n2\n3\n4\n0\n0\n"
    );
}

#[test]
fn m12_hibiki_headless_starts_and_exits_on_sigterm() {
    let bin = ensure_hibiki_built();
    let rt = TempDir::new("headless_sigterm");

    let mut child = Command::new(bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn hibiki");

    let rx = spawn_line_reader(child.stdout.take().unwrap());
    let line = wait_for_line(&rx, Duration::from_secs(10), |l| {
        l.starts_with("WAYLAND_DISPLAY=")
    });
    let sock = line.trim_start_matches("WAYLAND_DISPLAY=").trim();
    assert!(!sock.is_empty(), "empty WAYLAND_DISPLAY");
    assert!(
        rt.path().join(sock).exists(),
        "wayland socket {:?} not found",
        rt.path().join(sock)
    );

    send_sigterm(&child);
    let status = wait_with_timeout(&mut child, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0), "expected clean exit 0 on SIGTERM");
}

#[test]
fn m12_hibiki_startup_command_option() {
    let bin = ensure_hibiki_built();
    let rt = TempDir::new("startup_cmd");
    let marker = rt.path().join("started.txt");
    let cmd = format!("printf '%s' \"$WAYLAND_DISPLAY\" > {}", marker.display());

    let mut child = Command::new(bin)
        .arg("-s")
        .arg(&cmd)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn hibiki -s");

    let rx = spawn_line_reader(child.stdout.take().unwrap());
    let line = wait_for_line(&rx, Duration::from_secs(10), |l| {
        l.starts_with("WAYLAND_DISPLAY=")
    });
    let sock = line.trim_start_matches("WAYLAND_DISPLAY=").trim().to_string();

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if marker.exists() {
            if let Ok(content) = fs::read_to_string(&marker) {
                if !content.is_empty() {
                    assert_eq!(content.trim(), sock);
                    send_sigterm(&child);
                    let status = wait_with_timeout(&mut child, Duration::from_secs(5));
                    assert_eq!(status.code(), Some(0));
                    return;
                }
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    send_sigterm(&child);
    let _ = wait_with_timeout(&mut child, Duration::from_secs(5));
    panic!("startup command did not write WAYLAND_DISPLAY to {:?}", marker);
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
        /* wait for configure events or SIGTERM */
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

#[test]
fn m12_hibiki_client_window_map_tiling_and_unmap() {
    let bin = ensure_hibiki_built();
    let rt = TempDir::new("client_tiling");
    let client_bin = build_test_wayland_client(rt.path());

    let mut wm = Command::new(bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hibiki");

    let wm_rx = spawn_line_reader(wm.stdout.take().unwrap());
    let line = wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("WAYLAND_DISPLAY=")
    });
    let sock = line.trim_start_matches("WAYLAND_DISPLAY=").trim().to_string();

    // Launch client 1
    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn client 1");
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());

    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    });
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1280 720");

    // Launch client 2 -> both should be tiled to 640x720
    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &sock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn client 2");
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());

    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    });
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 640 720");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 640 720");

    // Terminate both clients -> expect 2 unmap callbacks
    let _ = c1.kill();
    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));

    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: unmap ")
    });
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: unmap ")
    });

    send_sigterm(&wm);
    let status = wait_with_timeout(&mut wm, Duration::from_secs(5));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn m12_hibiki_uses_kaze_fn_ptr_callbacks() {
    let main_kz = repo_root().join("hibiki/main.kz");
    let src = fs::read_to_string(&main_kz)
        .unwrap_or_else(|e| panic!("failed to read {:?}: {}", main_kz, e));
    assert!(
        src.contains("fn_ptr("),
        "hibiki/main.kz must register callbacks with fn_ptr(...)"
    );
    assert!(
        src.contains("use \"wm.kz\""),
        "hibiki/main.kz must use wm.kz for layout and keybinding logic"
    );
}
