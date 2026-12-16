// M18: 実機 3 モニタ異解像度・モニタ単体 layer-shell・ポインタ相対座標・
//      virtual-keyboard-v1・モニタ別ワークスペースの自動回帰テスト。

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
            "kaze_m18_test_{}_{}_{}",
            prefix,
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).expect("create temp dir");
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
            let bin = root.join("hibiki/hibiki");
            let _ = fs::remove_file(&bin);
            let out = Command::new("bash")
                .arg(root.join("hibiki/build.sh"))
                .current_dir(&root)
                .env("KAZE_BIN", kaze_bin())
                .output()
                .expect("run hibiki/build.sh");
            assert!(
                out.status.success(),
                "hibiki/build.sh failed:\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(bin.exists(), "hibiki binary missing");
            bin
        })
        .as_path()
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

#[track_caller]
fn wait_for_line<F>(rx: &mpsc::Receiver<String>, timeout: Duration, mut pred: F) -> String
where
    F: FnMut(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut seen = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            panic!("timed out waiting for line; seen:\n{}", seen.join("\n"));
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => {
                if pred(&line) {
                    return line;
                }
                seen.push(line);
            }
            Err(_) => panic!("stream ended/timeout; seen:\n{}", seen.join("\n")),
        }
    }
}

#[track_caller]
fn collect_until<F>(rx: &mpsc::Receiver<String>, timeout: Duration, mut stop: F) -> Vec<String>
where
    F: FnMut(&str) -> bool,
{
    let deadline = Instant::now() + timeout;
    let mut lines = Vec::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            panic!("timed out collecting; seen:\n{}", lines.join("\n"));
        }
        match rx.recv_timeout(deadline - now) {
            Ok(line) => {
                let done = stop(&line);
                lines.push(line);
                if done {
                    return lines;
                }
            }
            Err(_) => panic!("stream ended while collecting; seen:\n{}", lines.join("\n")),
        }
    }
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let start = Instant::now();
    loop {
        if let Some(st) = child.try_wait().expect("try_wait") {
            return st;
        }
        if start.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            panic!("process did not exit in {:?}", timeout);
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn build_ctl_client(dir: &Path) -> PathBuf {
    let src = dir.join("ctl.c");
    fs::write(
        &src,
        r#"
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
int main(int argc, char **argv) {
    if (argc < 3) return 2;
    int fd = socket(AF_UNIX, SOCK_DGRAM, 0);
    if (fd < 0) return 1;
    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    size_t plen = strlen(argv[1]);
    memcpy(addr.sun_path, argv[1], plen + 1);
    socklen_t len = (socklen_t)(offsetof(struct sockaddr_un, sun_path) + plen + 1);
    if (connect(fd, (struct sockaddr *)&addr, len) < 0) { close(fd); return 1; }
    if (send(fd, argv[2], strlen(argv[2]), 0) < 0) { close(fd); return 1; }
    close(fd);
    return 0;
}
"#,
    )
    .expect("write ctl.c");
    let bin = dir.join("ctl_client");
    let cc = Command::new("gcc").arg(&src).arg("-o").arg(&bin).output().expect("gcc ctl");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    bin
}

fn send_ctl_and_wait(ctl: &Path, sock: &str, rx: &mpsc::Receiver<String>, msg: &str, echo: &str) {
    let st = Command::new(ctl).arg(sock).arg(msg).status().expect("send ctl");
    assert!(st.success(), "ctl send failed: {}", msg);
    wait_for_line(rx, Duration::from_secs(5), |l| l == echo);
}

fn query_info(ctl: &Path, sock: &str, rx: &mpsc::Receiver<String>) -> Vec<String> {
    let st = Command::new(ctl).arg(sock).arg("info").status().expect("send info");
    assert!(st.success());
    collect_until(rx, Duration::from_secs(5), |l| l == "hibiki: ctl info")
}

fn parse_map_id(line: &str) -> i64 {
    line.trim_start_matches("hibiki: map ")
        .trim()
        .parse::<i64>()
        .expect("parse map id")
}

fn find_view_line<'a>(info: &'a [String], id: i64) -> &'a str {
    let prefix = format!("hibiki: view {} ", id);
    info.iter()
        .find(|l| l.starts_with(&prefix))
        .map(|s| s.as_str())
        .unwrap_or_else(|| panic!("view {} not found:\n{}", id, info.join("\n")))
}

fn build_wl_pointer_client(dir: &Path) -> PathBuf {
    let xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let deco_xml = "/usr/share/wayland-protocols/unstable/xdg-decoration/xdg-decoration-unstable-v1.xml";
    let hdr = dir.join("xdg-shell-client-protocol.h");
    let code = dir.join("xdg-shell-protocol.c");
    let deco_hdr = dir.join("xdg-decoration-client-protocol.h");
    let deco_code = dir.join("xdg-decoration-protocol.c");
    assert!(Command::new("wayland-scanner").args(["client-header", xml]).arg(&hdr).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["private-code", xml]).arg(&code).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["client-header", deco_xml]).arg(&deco_hdr).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["private-code", deco_xml]).arg(&deco_code).status().unwrap().success());

    let src = dir.join("wl_ptr_client.c");
    fs::write(
        &src,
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
#include "xdg-decoration-client-protocol.h"

static struct wl_compositor *compositor = NULL;
static struct wl_shm *shm = NULL;
static struct xdg_wm_base *wm_base = NULL;
static struct zxdg_decoration_manager_v1 *deco_mgr = NULL;
static struct wl_data_device_manager *data_dev_mgr = NULL;
static struct wl_data_device *data_dev = NULL;
static struct wl_seat *seat = NULL;
static struct wl_pointer *pointer = NULL;
static struct wl_surface *surface = NULL;
static struct wl_buffer *buffer = NULL;
static int configured = 0;
static int last_w = 0, last_h = 0;
static volatile sig_atomic_t running = 1;

static void on_term(int s) { (void)s; running = 0; }
static void ping(void *d, struct xdg_wm_base *b, uint32_t s) { (void)d; xdg_wm_base_pong(b, s); }
static const struct xdg_wm_base_listener wm_l = { .ping = ping };

static void ptr_enter(void *d, struct wl_pointer *p, uint32_t ser, struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
    (void)d; (void)p; (void)ser; (void)s;
    printf("pointer-enter %d %d\n", wl_fixed_to_int(sx), wl_fixed_to_int(sy));
    fflush(stdout);
}
static void ptr_leave(void *d, struct wl_pointer *p, uint32_t ser, struct wl_surface *s) {
    (void)d; (void)p; (void)ser; (void)s;
    if (getenv("TEST_PTR_EVENTS")) {
        printf("pointer-leave\n");
        fflush(stdout);
    }
}
static void ptr_motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t sx, wl_fixed_t sy) {
    (void)d; (void)p; (void)t;
    printf("pointer-motion %d %d\n", wl_fixed_to_int(sx), wl_fixed_to_int(sy));
    fflush(stdout);
}
static void ptr_button(void *d, struct wl_pointer *p, uint32_t ser, uint32_t t, uint32_t b, uint32_t st) {
    (void)d; (void)p; (void)ser; (void)t;
    if (getenv("TEST_PTR_EVENTS")) {
        printf("pointer-button %u %u\n", b, st);
        fflush(stdout);
    }
}
static void ptr_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { (void)d; (void)p; (void)t; (void)a; (void)v; }
static void ptr_frame(void *d, struct wl_pointer *p) {
    (void)d; (void)p;
    if (getenv("TEST_PTR_EVENTS")) {
        printf("pointer-frame\n");
        fflush(stdout);
    }
}
static void ptr_axis_src(void *d, struct wl_pointer *p, uint32_t s) { (void)d; (void)p; (void)s; }
static void ptr_axis_stop(void *d, struct wl_pointer *p, uint32_t t, uint32_t a) { (void)d; (void)p; (void)t; (void)a; }
static void ptr_axis_disc(void *d, struct wl_pointer *p, uint32_t a, int32_t dsc) { (void)d; (void)p; (void)a; (void)dsc; }
static const struct wl_pointer_listener ptr_l = {
    .enter = ptr_enter, .leave = ptr_leave, .motion = ptr_motion, .button = ptr_button,
    .axis = ptr_axis, .frame = ptr_frame, .axis_source = ptr_axis_src,
    .axis_stop = ptr_axis_stop, .axis_discrete = ptr_axis_disc,
};

static void seat_caps(void *d, struct wl_seat *s, uint32_t caps) {
    (void)d;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
        pointer = wl_seat_get_pointer(s);
        wl_pointer_add_listener(pointer, &ptr_l, NULL);
    }
}
static void seat_name(void *d, struct wl_seat *s, const char *n) { (void)d; (void)s; (void)n; }
static const struct wl_seat_listener seat_l = { .capabilities = seat_caps, .name = seat_name };

static void deco_cfg(void *d, struct zxdg_toplevel_decoration_v1 *deco, uint32_t mode) {
    (void)d; (void)deco;
    printf("deco-mode %u\n", mode);
    fflush(stdout);
}
static const struct zxdg_toplevel_decoration_v1_listener deco_l = { .configure = deco_cfg };

static void offer_cb(void *d, struct wl_data_offer *o, const char *mime) {
    (void)d; (void)o;
    if (strcmp(mime, "image/png") == 0) {
        printf("data-offer image/png\n");
        fflush(stdout);
    }
}
static const struct wl_data_offer_listener offer_l = { .offer = offer_cb };
static void dd_offer(void *d, struct wl_data_device *dd, struct wl_data_offer *o) {
    (void)d; (void)dd;
    wl_data_offer_add_listener(o, &offer_l, NULL);
}
static void dd_enter(void *d, struct wl_data_device *dd, uint32_t s, struct wl_surface *sf, wl_fixed_t x, wl_fixed_t y, struct wl_data_offer *o) { (void)d;(void)dd;(void)s;(void)sf;(void)x;(void)y;(void)o; }
static void dd_leave(void *d, struct wl_data_device *dd) { (void)d;(void)dd; }
static void dd_motion(void *d, struct wl_data_device *dd, uint32_t t, wl_fixed_t x, wl_fixed_t y) { (void)d;(void)dd;(void)t;(void)x;(void)y; }
static void dd_drop(void *d, struct wl_data_device *dd) { (void)d;(void)dd; }
static void dd_selection(void *d, struct wl_data_device *dd, struct wl_data_offer *o) {
    (void)d; (void)dd;
    if (o) {
        printf("data-selection\n");
        fflush(stdout);
    }
}
static const struct wl_data_device_listener dd_l = {
    .data_offer = dd_offer, .enter = dd_enter, .leave = dd_leave,
    .motion = dd_motion, .drop = dd_drop, .selection = dd_selection,
};

static void reg_global(void *d, struct wl_registry *r, uint32_t n, const char *iface, uint32_t v) {
    (void)d; (void)v;
    if (strcmp(iface, wl_compositor_interface.name) == 0) compositor = wl_registry_bind(r, n, &wl_compositor_interface, 4);
    else if (strcmp(iface, wl_shm_interface.name) == 0) shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
    else if (strcmp(iface, xdg_wm_base_interface.name) == 0) {
        wm_base = wl_registry_bind(r, n, &xdg_wm_base_interface, 1);
        xdg_wm_base_add_listener(wm_base, &wm_l, NULL);
    } else if (strcmp(iface, zxdg_decoration_manager_v1_interface.name) == 0) {
        deco_mgr = wl_registry_bind(r, n, &zxdg_decoration_manager_v1_interface, 1);
    } else if (strcmp(iface, wl_data_device_manager_interface.name) == 0) {
        data_dev_mgr = wl_registry_bind(r, n, &wl_data_device_manager_interface, 1);
    } else if (strcmp(iface, wl_seat_interface.name) == 0) {
        seat = wl_registry_bind(r, n, &wl_seat_interface, 5);
        wl_seat_add_listener(seat, &seat_l, NULL);
    } else if (strcmp(iface, "zwp_virtual_keyboard_manager_v1") == 0) {
        printf("global %s\n", iface);
        fflush(stdout);
    }
}
static void reg_rem(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_l = { .global = reg_global, .global_remove = reg_rem };

static void tl_cfg(void *d, struct xdg_toplevel *t, int32_t w, int32_t h, struct wl_array *st) { (void)d; (void)t; (void)st; last_w = w; last_h = h; }
static void tl_close(void *d, struct xdg_toplevel *t) { (void)d; (void)t; running = 0; }
static const struct xdg_toplevel_listener tl_l = { .configure = tl_cfg, .close = tl_close };

static void xs_cfg(void *d, struct xdg_surface *xs, uint32_t ser) {
    (void)d;
    xdg_surface_ack_configure(xs, ser);
    if (!configured) { wl_surface_attach(surface, buffer, 0, 0); configured = 1; }
    wl_surface_commit(surface);
    printf("configured %d %d\n", last_w, last_h);
    fflush(stdout);
}
static const struct xdg_surface_listener xs_l = { .configure = xs_cfg };

int main(void) {
    signal(SIGTERM, on_term);
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return 1;
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_l, NULL);
    wl_display_roundtrip(dpy);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !wm_base) return 2;
    if (data_dev_mgr && seat) {
        data_dev = wl_data_device_manager_get_data_device(data_dev_mgr, seat);
        wl_data_device_add_listener(data_dev, &dd_l, NULL);
    }

    int w = 1920, h = 1080, stride = w * 4, size = stride * h;
    int fd = memfd_create("m18-buf", 0);
    if (ftruncate(fd, size) != 0) return 3;
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);

    surface = wl_compositor_create_surface(compositor);
    struct xdg_surface *xs = xdg_wm_base_get_xdg_surface(wm_base, surface);
    xdg_surface_add_listener(xs, &xs_l, NULL);
    struct xdg_toplevel *tl = xdg_surface_get_toplevel(xs);
    const char *env_app = getenv("TEST_APP_ID");
    if (env_app && env_app[0]) xdg_toplevel_set_app_id(tl, env_app);
    const char *env_title = getenv("TEST_TITLE");
    if (env_title && env_title[0]) xdg_toplevel_set_title(tl, env_title);
    if (deco_mgr) {
        // WezTerm と同じく初期 commit 前 (surface->initialized == false) に decoration を要求する
        struct zxdg_toplevel_decoration_v1 *deco =
            zxdg_decoration_manager_v1_get_toplevel_decoration(deco_mgr, tl);
        zxdg_toplevel_decoration_v1_add_listener(deco, &deco_l, NULL);
        zxdg_toplevel_decoration_v1_set_mode(deco, ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE);
    }
    xdg_toplevel_add_listener(tl, &tl_l, NULL);
    wl_surface_commit(surface);

    struct xdg_popup *popup = NULL;
    struct xdg_surface *pxs = NULL;
    struct wl_surface *psurf = NULL;
    if (getenv("TEST_POPUP")) {
        wl_display_roundtrip(dpy);
        struct xdg_positioner *pos = xdg_wm_base_create_positioner(wm_base);
        xdg_positioner_set_size(pos, 120, 80);
        xdg_positioner_set_anchor_rect(pos, 10, 10, 10, 10);
        psurf = wl_compositor_create_surface(compositor);
        pxs = xdg_wm_base_get_xdg_surface(wm_base, psurf);
        popup = xdg_surface_get_popup(pxs, xs, pos);
        xdg_positioner_destroy(pos);
        wl_surface_commit(psurf);
        wl_display_roundtrip(dpy);
        xdg_popup_destroy(popup);
        xdg_surface_destroy(pxs);
        wl_surface_destroy(psurf);
        printf("popup-ok\n");
        fflush(stdout);
    }
    if (getenv("TEST_REQ_FS")) {
        wl_display_roundtrip(dpy);
        xdg_toplevel_set_fullscreen(tl, NULL);
        wl_display_roundtrip(dpy);
        printf("req-fs-sent\n");
        fflush(stdout);
    }

    while (running && wl_display_dispatch(dpy) != -1) {}
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    )
    .expect("write wl_ptr_client.c");
    let bin = dir.join("wl_ptr_client");
    let cc = Command::new("gcc")
        .arg(&src)
        .arg(&code)
        .arg(&deco_code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("gcc wl_ptr_client");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    bin
}

fn build_layer_bar_client(dir: &Path) -> PathBuf {
    let xml = repo_root().join("hibiki/wlr-layer-shell-unstable-v1.xml");
    let xdg_xml = "/usr/share/wayland-protocols/stable/xdg-shell/xdg-shell.xml";
    let hdr = dir.join("wlr-layer-shell-client.h");
    let code = dir.join("wlr-layer-shell-client.c");
    let xdg_hdr = dir.join("xdg-shell-client-protocol.h");
    let xdg_code = dir.join("xdg-shell-protocol.c");
    assert!(Command::new("wayland-scanner").args(["client-header", xdg_xml]).arg(&xdg_hdr).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["private-code", xdg_xml]).arg(&xdg_code).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["client-header"]).arg(&xml).arg(&hdr).status().unwrap().success());
    assert!(Command::new("wayland-scanner").args(["private-code"]).arg(&xml).arg(&code).status().unwrap().success());

    let src = dir.join("layer_bar.c");
    fs::write(
        &src,
        r#"
#define _GNU_SOURCE
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <unistd.h>
#include <wayland-client.h>
#include <errno.h>
#include <poll.h>
#include "xdg-shell-client-protocol.h"
#include "wlr-layer-shell-client.h"

static struct wl_compositor *compositor = NULL;
static struct wl_shm *shm = NULL;
static struct zwlr_layer_shell_v1 *layer_shell = NULL;
static struct wl_output *outputs[8];
static int out_count = 0;
static volatile sig_atomic_t running = 1;
static void on_term(int s) { (void)s; running = 0; }

struct bar_ctx {
    int idx;
    struct wl_surface *surface;
    struct wl_buffer *buffer;
    int configured;
    struct zwlr_layer_surface_v1 *ls;
    struct wl_surface *psurf;
    struct xdg_surface *pxs;
    struct xdg_popup *popup;
    struct wl_buffer *pbuf;
    int pmapped;
};

// TEST_BAR_POPUP が設定されているときだけ、各 bar に popup を 1 つずつ出す。
// 手順は Waybar（gtk-layer-shell）のツールチップと同じ:
// xdg_surface.get_popup（親なし）→ zwlr_layer_surface_v1.get_popup → 初回コミット。
static int popup_mode = 0;
static int popups_destroyed = 0;
static struct wl_display *g_dpy = NULL;
static struct xdg_wm_base *wm_base = NULL;
static struct wl_seat *seat = NULL;
static struct wl_pointer *pointer = NULL;
static struct bar_ctx *ctxs[8];
static int ctx_count = 0;
static volatile sig_atomic_t destroy_req = 0;
static void on_usr1(int s) { (void)s; destroy_req = 1; }

static void wm_ping(void *d, struct xdg_wm_base *b, uint32_t s) { (void)d; xdg_wm_base_pong(b, s); }
static const struct xdg_wm_base_listener wm_l = { .ping = wm_ping };

static void sync_done(void *d, struct wl_callback *cb, uint32_t t) {
    struct bar_ctx *ctx = d;
    (void)t;
    wl_callback_destroy(cb);
    printf("popup %d mapped\n", ctx->idx);
    fflush(stdout);
}
static const struct wl_callback_listener sync_l = { .done = sync_done };

static void pxs_cfg(void *d, struct xdg_surface *xs, uint32_t ser) {
    struct bar_ctx *ctx = d;
    xdg_surface_ack_configure(xs, ser);
    if (!ctx->pmapped) {
        ctx->pmapped = 1;
        // GTK と同じ順序: ack_configure のあと、window geometry と入力領域を設定してから attach・commit
        xdg_surface_set_window_geometry(xs, 45, 45, 120, 80);
        struct wl_region *rg = wl_compositor_create_region(compositor);
        wl_region_add(rg, 45, 45, 120, 80);
        wl_surface_set_input_region(ctx->psurf, rg);
        wl_region_destroy(rg);
        wl_surface_attach(ctx->psurf, ctx->pbuf, 0, 0);
        wl_surface_commit(ctx->psurf);
        // コンポジタがこのコミットまでを処理し終えたら "mapped" を出す
        struct wl_callback *cb = wl_display_sync(g_dpy);
        wl_callback_add_listener(cb, &sync_l, ctx);
    } else {
        wl_surface_commit(ctx->psurf);
    }
}
static const struct xdg_surface_listener pxs_l = { .configure = pxs_cfg };

static void pop_cfg(void *d, struct xdg_popup *p, int32_t x, int32_t y, int32_t w, int32_t h) {
    struct bar_ctx *ctx = d;
    (void)p;
    printf("popup %d configured %d %d %d %d\n", ctx->idx, x, y, w, h);
    fflush(stdout);
}
static void pop_done(void *d, struct xdg_popup *p) {
    struct bar_ctx *ctx = d;
    (void)p;
    printf("popup %d done\n", ctx->idx);
    fflush(stdout);
}
static const struct xdg_popup_listener pop_l = { .configure = pop_cfg, .popup_done = pop_done };

// 親 bar の左上を原点に、anchor_rect (200,0,40,42) の下端中央（220,42）の下へ 120x80 を置く。
// 期待する popup の位置は bar 内で (160, 42)、大きさは 120x80。
static void make_popup(struct bar_ctx *ctx) {
    // 実機の GTK のツールチップと同じく、影のための余白 45px を四方に持つバッファにする。
    // window geometry と入力領域は本体 (45,45,120,80) だけ（pxs_cfg で設定する）。
    int w = 120, h = 80, sm = 45;
    int bw = w + 2 * sm, bh = h + 2 * sm, stride = bw * 4, size = stride * bh;
    int fd = memfd_create("popup-buf", 0);
    if (fd < 0 || ftruncate(fd, size) != 0) exit(4);
    struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
    ctx->pbuf = wl_shm_pool_create_buffer(pool, 0, bw, bh, stride, WL_SHM_FORMAT_XRGB8888);
    wl_shm_pool_destroy(pool);
    close(fd);

    struct xdg_positioner *pos = xdg_wm_base_create_positioner(wm_base);
    xdg_positioner_set_size(pos, w, h);
    xdg_positioner_set_anchor_rect(pos, 200, 0, 40, 42);
    xdg_positioner_set_anchor(pos, XDG_POSITIONER_ANCHOR_BOTTOM);
    xdg_positioner_set_gravity(pos, XDG_POSITIONER_GRAVITY_BOTTOM);
    ctx->psurf = wl_compositor_create_surface(compositor);
    ctx->pxs = xdg_wm_base_get_xdg_surface(wm_base, ctx->psurf);
    xdg_surface_add_listener(ctx->pxs, &pxs_l, ctx);
    ctx->popup = xdg_surface_get_popup(ctx->pxs, NULL, pos);
    xdg_popup_add_listener(ctx->popup, &pop_l, ctx);
    zwlr_layer_surface_v1_get_popup(ctx->ls, ctx->popup);
    xdg_positioner_destroy(pos);
    wl_surface_commit(ctx->psurf);
}

static void destroy_popups(void) {
    popups_destroyed = 1;
    for (int i = 0; i < ctx_count; i++) {
        struct bar_ctx *c = ctxs[i];
        if (!c->popup) continue;
        xdg_popup_destroy(c->popup);
        xdg_surface_destroy(c->pxs);
        wl_surface_destroy(c->psurf);
        wl_buffer_destroy(c->pbuf);
        c->popup = NULL;
        c->pxs = NULL;
        c->psurf = NULL;
        c->pbuf = NULL;
    }
}

static const char *surf_kind(struct wl_surface *s, int *idx) {
    for (int i = 0; i < ctx_count; i++) {
        if (ctxs[i]->psurf == s) { *idx = i; return "popup"; }
        if (ctxs[i]->surface == s) { *idx = i; return "bar"; }
    }
    return NULL;
}
static void ptr_enter(void *d, struct wl_pointer *p, uint32_t ser, struct wl_surface *s, wl_fixed_t sx, wl_fixed_t sy) {
    int idx = -1;
    const char *kind = surf_kind(s, &idx);
    (void)d; (void)p; (void)ser;
    if (kind) {
        printf("%s %d pointer-enter %d %d\n", kind, idx, wl_fixed_to_int(sx), wl_fixed_to_int(sy));
        fflush(stdout);
    }
}
static void ptr_leave(void *d, struct wl_pointer *p, uint32_t ser, struct wl_surface *s) { (void)d; (void)p; (void)ser; (void)s; }
static void ptr_motion(void *d, struct wl_pointer *p, uint32_t t, wl_fixed_t sx, wl_fixed_t sy) { (void)d; (void)p; (void)t; (void)sx; (void)sy; }
static void ptr_button(void *d, struct wl_pointer *p, uint32_t ser, uint32_t t, uint32_t b, uint32_t st) { (void)d; (void)p; (void)ser; (void)t; (void)b; (void)st; }
static void ptr_axis(void *d, struct wl_pointer *p, uint32_t t, uint32_t a, wl_fixed_t v) { (void)d; (void)p; (void)t; (void)a; (void)v; }
static const struct wl_pointer_listener ptr_l = {
    .enter = ptr_enter, .leave = ptr_leave, .motion = ptr_motion, .button = ptr_button, .axis = ptr_axis,
};
static void seat_caps(void *d, struct wl_seat *s, uint32_t caps) {
    (void)d;
    if ((caps & WL_SEAT_CAPABILITY_POINTER) && !pointer) {
        pointer = wl_seat_get_pointer(s);
        wl_pointer_add_listener(pointer, &ptr_l, NULL);
        printf("pointer-ready\n");
        fflush(stdout);
    }
}
static const struct wl_seat_listener seat_l = { .capabilities = seat_caps };

static void ls_cfg(void *d, struct zwlr_layer_surface_v1 *ls, uint32_t ser, uint32_t w, uint32_t h) {
    struct bar_ctx *ctx = d;
    zwlr_layer_surface_v1_ack_configure(ls, ser);
    if (!ctx->configured) {
        wl_surface_attach(ctx->surface, ctx->buffer, 0, 0);
        ctx->configured = 1;
    }
    wl_surface_commit(ctx->surface);
    printf("bar %d configured %u %u\n", ctx->idx, w, h);
    fflush(stdout);
    if (popup_mode && !ctx->popup && !popups_destroyed) make_popup(ctx);
}
static void ls_closed(void *d, struct zwlr_layer_surface_v1 *ls) { (void)d; (void)ls; running = 0; }
static const struct zwlr_layer_surface_v1_listener ls_l = { .configure = ls_cfg, .closed = ls_closed };

static void reg_global(void *d, struct wl_registry *r, uint32_t n, const char *iface, uint32_t v) {
    (void)d; (void)v;
    if (strcmp(iface, wl_compositor_interface.name) == 0) compositor = wl_registry_bind(r, n, &wl_compositor_interface, 4);
    else if (strcmp(iface, wl_shm_interface.name) == 0) shm = wl_registry_bind(r, n, &wl_shm_interface, 1);
    else if (strcmp(iface, zwlr_layer_shell_v1_interface.name) == 0) layer_shell = wl_registry_bind(r, n, &zwlr_layer_shell_v1_interface, 4);
    else if (popup_mode && strcmp(iface, xdg_wm_base_interface.name) == 0) wm_base = wl_registry_bind(r, n, &xdg_wm_base_interface, 1);
    else if (popup_mode && strcmp(iface, wl_seat_interface.name) == 0) seat = wl_registry_bind(r, n, &wl_seat_interface, 1);
    else if (strcmp(iface, wl_output_interface.name) == 0 && out_count < 8) {
        outputs[out_count++] = wl_registry_bind(r, n, &wl_output_interface, 1);
    }
}
static void reg_rem(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener reg_l = { .global = reg_global, .global_remove = reg_rem };

int main(void) {
    signal(SIGTERM, on_term);
    popup_mode = getenv("TEST_BAR_POPUP") != NULL;
    struct wl_display *dpy = wl_display_connect(NULL);
    if (!dpy) return 1;
    g_dpy = dpy;
    struct wl_registry *reg = wl_display_get_registry(dpy);
    wl_registry_add_listener(reg, &reg_l, NULL);
    wl_display_roundtrip(dpy);
    if (!compositor || !shm || !layer_shell || out_count == 0) return 2;
    if (popup_mode) {
        if (!wm_base || !seat) return 5;
        xdg_wm_base_add_listener(wm_base, &wm_l, NULL);
        wl_seat_add_listener(seat, &seat_l, NULL);
        signal(SIGUSR1, on_usr1);
    }

    for (int i = 0; i < out_count; i++) {
        struct bar_ctx *ctx = calloc(1, sizeof(*ctx));
        ctx->idx = i;
        int w = 1920, h = 42, stride = w * 4, size = stride * h;
        int fd = memfd_create("bar-buf", 0);
        if (ftruncate(fd, size) != 0) return 3;
        struct wl_shm_pool *pool = wl_shm_create_pool(shm, fd, size);
        ctx->buffer = wl_shm_pool_create_buffer(pool, 0, w, h, stride, WL_SHM_FORMAT_XRGB8888);
        wl_shm_pool_destroy(pool);
        close(fd);

        ctx->surface = wl_compositor_create_surface(compositor);
        struct zwlr_layer_surface_v1 *ls = zwlr_layer_shell_v1_get_layer_surface(
            layer_shell, ctx->surface, outputs[i], ZWLR_LAYER_SHELL_V1_LAYER_TOP, "waybar-test");
        zwlr_layer_surface_v1_set_size(ls, 0, 42);
        zwlr_layer_surface_v1_set_anchor(ls,
            ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP | ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT | ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT);
        zwlr_layer_surface_v1_set_exclusive_zone(ls, 42);
        ctx->ls = ls;
        // popup のテストでは、実機の Waybar と同じ余白（上 6・左右 8）を付ける。
        // bar が出力の原点にあると、popup を原点基準で置いても位置が合ってしまうため。
        if (popup_mode) zwlr_layer_surface_v1_set_margin(ls, 6, 8, 0, 8);
        if (ctx_count < 8) ctxs[ctx_count++] = ctx;
        zwlr_layer_surface_v1_add_listener(ls, &ls_l, ctx);
        wl_surface_commit(ctx->surface);
    }

    if (!popup_mode) {
        while (running && wl_display_dispatch(dpy) != -1) {}
    } else {
        // SIGUSR1 を受けたら、bar を残したまま popup だけを破棄する（ツールチップの出入りと同じ）
        while (running) {
            while (wl_display_prepare_read(dpy) != 0) {
                if (wl_display_dispatch_pending(dpy) == -1) goto out;
            }
            wl_display_flush(dpy);
            struct pollfd pfd = { wl_display_get_fd(dpy), POLLIN, 0 };
            int r = poll(&pfd, 1, 200);
            if (r > 0) {
                if (wl_display_read_events(dpy) == -1) break;
            } else {
                wl_display_cancel_read(dpy);
                if (r < 0 && errno != EINTR) break;
            }
            if (wl_display_dispatch_pending(dpy) == -1) break;
            if (destroy_req) {
                destroy_req = 0;
                destroy_popups();
                wl_display_roundtrip(dpy);
                printf("popups destroyed\n");
                fflush(stdout);
            }
        }
    }
out:
    wl_display_disconnect(dpy);
    return 0;
}
"#,
    )
    .expect("write layer_bar.c");
    let bin = dir.join("layer_bar");
    let cc = Command::new("gcc")
        .arg(&src)
        .arg(&code)
        .arg(&xdg_code)
        .arg(format!("-I{}", dir.display()))
        .arg("-lwayland-client")
        .arg("-o")
        .arg(&bin)
        .output()
        .expect("gcc layer_bar");
    assert!(cc.status.success(), "{}", String::from_utf8_lossy(&cc.stderr));
    bin
}

fn spawn_3mon_hibiki(rt: &Path, extra_cfg: &str, extra_envs: &[(&str, &str)]) -> (Child, mpsc::Receiver<String>, String, String) {
    let cfg_path = rt.join("hibiki.conf");
    let cfg = format!(
        "output HEADLESS-1 pos 0 0 resolution 1920x1080\n\
         output HEADLESS-2 pos 1920 0 resolution 1920x1080\n\
         output HEADLESS-3 pos 3840 0 resolution 1920x1080\n\
         workspace 1 output HEADLESS-1\n\
         workspace 2 output HEADLESS-2\n\
         workspace 3 output HEADLESS-3\n\
         {}\n",
        extra_cfg
    );
    fs::write(&cfg_path, cfg).expect("write config");

    let mut cmd = Command::new(ensure_hibiki_built());
    cmd.arg("-c")
        .arg(&cfg_path)
        .env("XDG_RUNTIME_DIR", rt)
        .env("HOME", rt)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_HEADLESS_OUTPUTS", "3")
        .env("HIBIKI_NO_XWAYLAND", "1")
        .env_remove("HIBIKI_CONFIG")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }
    let mut wm = cmd.spawn().expect("spawn hibiki");
    let rx = spawn_line_reader(wm.stdout.take().unwrap());
    let wl = wait_for_line(&rx, Duration::from_secs(10), |l| l.starts_with("WAYLAND_DISPLAY="))
        .trim_start_matches("WAYLAND_DISPLAY=")
        .trim()
        .to_string();
    let ctl = wait_for_line(&rx, Duration::from_secs(10), |l| l.starts_with("HIBIKI_CTL="))
        .trim_start_matches("HIBIKI_CTL=")
        .trim()
        .to_string();
    (wm, rx, wl, ctl)
}

#[test]
fn m18_three_monitor_output_config_and_per_output_layer_bar() {
    let rt = TempDir::new("3mon_bar");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let bar_bin = build_layer_bar_client(rt.path());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    // 3 出力すべてにトップバー (height=42, exclusive_zone=42) を張る
    let mut bar = Command::new(&bar_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bar");
    let bar_rx = spawn_line_reader(bar.stdout.take().unwrap());

    // 全 3 本のバーが 7664px ではなく、各モニタ単体の 1920x42 で configure されること
    let mut seen = [false; 3];
    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen.iter().all(|&b| b) {
        let rem = deadline.saturating_duration_since(Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for all 3 bars: {:?}", seen);
        let line = wait_for_line(&bar_rx, rem, |l| l.starts_with("bar "));
        assert!(
            line.ends_with(" configured 1920 42"),
            "expected per-output 1920x42 bar, got: {}",
            line
        );
        let idx: usize = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        seen[idx] = true;
    }

    // ws1 (HEADLESS-1), ws2 (HEADLESS-2), ws3 (HEADLESS-3) に 1 枚ずつクライアントを配置
    let mut c1 = Command::new(&client_bin).env("XDG_RUNTIME_DIR", rt.path()).env("WAYLAND_DISPLAY", &wl).stdout(Stdio::piped()).spawn().unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key"); // Mod4+2
    let mut c2 = Command::new(&client_bin).env("XDG_RUNTIME_DIR", rt.path()).env("WAYLAND_DISPLAY", &wl).stdout(Stdio::piped()).spawn().unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    let id2 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 51", "hibiki: ctl key"); // Mod4+3
    let mut c3 = Command::new(&client_bin).env("XDG_RUNTIME_DIR", rt.path()).env("WAYLAND_DISPLAY", &wl).stdout(Stdio::piped()).spawn().unwrap();
    let c3_rx = spawn_line_reader(c3.stdout.take().unwrap());
    let id3 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c3_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");

    let info = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(find_view_line(&info, id1), format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 42 1920 1038", id1));
    assert_eq!(find_view_line(&info, id2), format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 1920 42 1920 1038", id2));
    assert_eq!(find_view_line(&info, id3), format!("hibiki: view {} ws 3 float 0 fullscreen 0 geom 3840 42 1920 1038", id3));

    for mut ch in [c1, c2, c3, bar] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

// T-11a: レイヤーシェルを親にした popup（Waybar のツールチップ）が、各モニタの bar を基準に表示される。
// 3 本の bar それぞれが get_popup で popup を出す。positioner は anchor_rect (200,0,40,42)・
// anchor bottom・gravity bottom・size 120x80 なので、bar 内の位置は (160, 42) になる。
// bar は実機の Waybar と同じ余白（上 6・左右 8）を付けて各モニタに置くので、bar の左上は
// (k*1920 + 8, 6)。popup の本体の内側 (50,30) は、グローバル座標
// (k*1920 + 8 + 160 + 50, 6 + 42 + 30) = (k*1920 + 218, 78) に当たる。
// popup は実機の GTK と同じく影の余白 45px を持つので、popup サーフェス内座標では (95, 75)。
#[test]
fn m18_layer_shell_popup_follows_bar_on_each_monitor() {
    let rt = TempDir::new("layer_popup");
    let ctl = build_ctl_client(rt.path());
    let bar_bin = build_layer_bar_client(rt.path());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    let mut bar = Command::new(&bar_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_BAR_POPUP", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn bar");
    let bar_pid = bar.id();
    let bar_rx = spawn_line_reader(bar.stdout.take().unwrap());

    // 3 本の popup が configure され、位置と大きさが positioner から計算した (160, 42, 120, 80) になること。
    // configure を受け取れなければ、ここで失敗する（popup が処理されていない）。
    let mut configured = [false; 3];
    let mut mapped = [false; 3];
    let mut pointer_ready = false;
    collect_until(&bar_rx, Duration::from_secs(10), |l| {
        let parts: Vec<&str> = l.split_whitespace().collect();
        if l == "pointer-ready" {
            pointer_ready = true;
        } else if parts.len() >= 3 && parts[0] == "popup" {
            let idx: usize = parts[1].parse().expect("popup index");
            match parts[2] {
                "configured" => {
                    assert_eq!(parts[3..].join(" "), "160 42 120 80", "popup {} geometry: {}", idx, l);
                    configured[idx] = true;
                }
                "mapped" => mapped[idx] = true,
                _ => panic!("unexpected popup line: {}", l),
            }
        }
        configured.iter().all(|&b| b) && mapped.iter().all(|&b| b)
    });
    println!("段階1: 3 つの popup が configure（160 42 120 80）され、mapped になった");

    // ポインタを動かして seat にポインタ機能を出させ、bar クライアントが wl_pointer を取るのを待つ
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 5 300", "hibiki: ctl pointer-move");
    if !pointer_ready {
        wait_for_line(&bar_rx, Duration::from_secs(5), |l| l == "pointer-ready");
    }
    println!("段階2: bar クライアントが wl_pointer を取得した");

    // 各モニタの popup の内側 (50,30) へ動かすと、その popup に pointer-enter が届くこと。
    // popup を bar の位置ではなく出力座標の原点を基準に置くと、bar の余白分だけずれるので、
    // 1 枚目でも届かない（2 枚目・3 枚目はさらに大きくずれる）。
    let mut entered = Vec::new();
    for k in 0..3 {
        let x = k * 1920 + 8 + 160 + 50;
        let y = 6 + 42 + 30;
        send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, &format!("pointer-move {} {}", x, y), "hibiki: ctl pointer-move");
        let line = wait_for_line(&bar_rx, Duration::from_secs(5), |l| {
            l.starts_with("popup ") && l.ends_with(" pointer-enter 95 75")
        });
        let idx: usize = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        println!("段階3: モニタ {} (x={}) の popup 内で、popup {} に pointer-enter が届いた", k, x, idx);
        entered.push(idx);
    }
    entered.sort();
    entered.dedup();
    assert_eq!(entered.len(), 3, "3 つのモニタで、別々の popup に pointer-enter が届くこと: {:?}", entered);

    // bar を残して popup だけを破棄しても、コンポジタが応答し続けること
    let sig = Command::new("kill")
        .args(["-USR1", &bar_pid.to_string()])
        .status()
        .expect("kill -USR1");
    assert!(sig.success());
    wait_for_line(&bar_rx, Duration::from_secs(5), |l| l == "popups destroyed");
    println!("段階4: popup を破棄した");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2138 78", "hibiki: ctl pointer-move");

    // bar ごと切断しても、コンポジタが終了コード 0 で終わること
    let _ = bar.kill();
    let _ = wait_with_timeout(&mut bar, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_pointer_surface_relative_motion_and_virtual_keyboard_global() {
    let rt = TempDir::new("ptr_rel_vkb");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let bar_bin = build_layer_bar_client(rt.path());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    let mut bar = Command::new(&bar_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let bar_rx = spawn_line_reader(bar.stdout.take().unwrap());
    for _ in 0..3 {
        wait_for_line(&bar_rx, Duration::from_secs(5), |l| l.ends_with(" configured 1920 42"));
    }

    // 2 枚目モニタ (ws2, geom 1920 42 1920 1038) にクライアントを出す
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    // zwp_virtual_keyboard_manager_v1 が Wayland global に公開されていること
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "global zwp_virtual_keyboard_manager_v1");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map "));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");

    // グローバル座標 (2020, 142) へポインタ移動 -> サーフェス (1920, 42) 基準の相対座標 (100, 100) で enter
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2020 142", "hibiki: ctl pointer-move");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "pointer-enter 100 100");
    // 同じサーフェス内で (2070, 192) へ移動 -> 相対座標 (150, 150) で motion が届くこと（グローバル座標ずれ再発防止）
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2070 192", "hibiki: ctl pointer-move");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "pointer-motion 150 150");

    for mut ch in [c2, bar] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_cursor_monitor_spawn_and_cross_monitor_move() {
    let rt = TempDir::new("cursor_spawn");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let marker = rt.path().join("spawned.txt");
    let term_cmd = format!("printf ok > {}", marker.display());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(
        rt.path(),
        "",
        &[("HIBIKI_TERM", &term_cmd)],
    );

    // 初期 ws=1 (左モニタ) だが、カーソルを真ん中モニタ (x=2100, y=300) に置いて Mod4+Return
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 65293", "hibiki: ctl key");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fs::read_to_string(&marker).ok().as_deref() == Some("ok") {
            break;
        }
        assert!(Instant::now() < deadline, "term marker not created");
        thread::sleep(Duration::from_millis(25));
    }

    // この時点で current_ws は真ん中モニタの ws 2 に切り替わっているので、起動したクライアントは ws 2 (x=1920) に出る
    let mut c = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c_rx = spawn_line_reader(c.stdout.take().unwrap());
    let id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "configured 1920 1080");

    let info = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(find_view_line(&info, id), format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 1920 0 1920 1080", id));

    // Mod4+Shift+3 (# = 35) で右モニタ (ws 3) へ送ると、即座に x=3840 に再配置されること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 35", "hibiki: ctl key");
    let info2 = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(find_view_line(&info2, id), format!("hibiki: view {} ws 3 float 0 fullscreen 0 geom 3840 0 1920 1080", id));

    let _ = c.kill();
    let _ = wait_with_timeout(&mut c, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_scratchpad_list_and_show_by_id() {
    let rt = TempDir::new("scratch_menu");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_APP_ID", "org.wezfurlong.wezterm")
        .env("TEST_TITLE", "Terminal 1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // Mod4+Shift+minus (underscore = 95) で id1 をスクラッチパッドへ
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");

    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_APP_ID", "google-chrome")
        .env("TEST_TITLE", "Browser 2")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    let id2 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // id2 もスクラッチパッドへ
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");

    // scratch-list で 2 件とも <id>\t<app>\t<title> で取得できること
    let list_path = rt.path().join("scratch.tsv");
    let cmd = format!("scratch-list {}", list_path.display());
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, &cmd, "hibiki: ctl scratch-list");
    let content = fs::read_to_string(&list_path).expect("read scratch.tsv");
    let lines: Vec<&str> = content.lines().collect();
    assert_eq!(lines.len(), 2, "unexpected scratch.tsv: {:?}", content);
    assert!(lines.contains(&format!("{}\torg.wezfurlong.wezterm\tTerminal 1", id1).as_str()), "{:?}", lines);
    assert!(lines.contains(&format!("{}\tgoogle-chrome\tBrowser 2", id2).as_str()), "{:?}", lines);

    // 真ん中モニタ (ws 2, x=1920..3840) にカーソルを置いて、先に入れた id1 を指定表示する
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");
    let show_cmd = format!("scratch-show {}", id1);
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, &show_cmd, "hibiki: ctl scratch-show");

    let info = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, id1),
        format!("hibiki: view {} ws 2 float 1 fullscreen 0 geom 2016 54 1728 972", id1)
    );
    assert!(info.iter().any(|l| l == &format!("hibiki: focused {}", id1)), "{:?}", info);

    for mut ch in [c1, c2] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_clipboard_wl_copy_paste_and_snap_special_keys() {
    let rt = TempDir::new("clip_snap");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let print_marker = rt.path().join("print.txt");
    let vol_marker = rt.path().join("vol.txt");
    let extra_cfg = format!(
        "bindsym Print exec printf shot > {}\n\
         bindsym XF86AudioRaiseVolume exec printf vol > {}\n\
         bindsym Mod4+Alt+Left snap left\n\
         bindsym Mod4+Alt+Right snap right\n\
         bindsym Mod4+Alt+Up fullscreen enable\n\
         bindsym Mod4+Alt+Down floating disable\n",
        print_marker.display(),
        vol_marker.display(),
    );
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), &extra_cfg, &[]);

    // 1) 実バイナリ wl-copy / wl-paste でクリップボード (data-control + request_set_selection) を検証
    let mut copy_child = Command::new("wl-copy")
        .arg("hibiki-clipboard-ok-日本語")
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wl-copy");
    // wl-copy はデフォルトでバックグラウンドにフォークする
    let copy_status = wait_with_timeout(&mut copy_child, Duration::from_secs(5));
    assert!(copy_status.success(), "wl-copy failed: {:?}", copy_status);

    let paste_out = Command::new("wl-paste")
        .arg("--no-newline")
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .output()
        .expect("run wl-paste");
    assert!(
        paste_out.status.success(),
        "wl-paste failed: {}",
        String::from_utf8_lossy(&paste_out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&paste_out.stdout),
        "hibiki-clipboard-ok-日本語"
    );

    // 2) Print (65377) と XF86AudioRaiseVolume (269025043) のキーバインドを検証
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 0 65377", "hibiki: ctl key");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 0 269025043", "hibiki: ctl key");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if fs::read_to_string(&print_marker).ok().as_deref() == Some("shot")
            && fs::read_to_string(&vol_marker).ok().as_deref() == Some("vol")
        {
            break;
        }
        assert!(Instant::now() < deadline, "Print/XF86Audio markers not created");
        thread::sleep(Duration::from_millis(25));
    }

    // 3) Windows 風スナップ (Mod4+Alt = 64|8 = 72) を検証（ws 1 = x=0..1920 で実行）
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");
    let mut c = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c_rx = spawn_line_reader(c.stdout.take().unwrap());
    let id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // Mod4+Alt+Left (65361) -> 左半分
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 72 65361", "hibiki: ctl key");
    let info_l = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_l, id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 0 0 960 1080", id)
    );

    // Mod4+Alt+Right (65363) -> 右半分
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 72 65363", "hibiki: ctl key");
    let info_r = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_r, id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 0 geom 960 0 960 1080", id)
    );

    // Mod4+Alt+Up (65362) -> fullscreen enable
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 72 65362", "hibiki: ctl key");
    let info_u = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_u, id),
        format!("hibiki: view {} ws 1 float 1 fullscreen 1 geom 0 0 1920 1080", id)
    );

    // Mod4+Alt+Down (65364) -> floating disable
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 72 65364", "hibiki: ctl key");
    let info_d = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_d, id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1920 1080", id)
    );

    let _ = c.kill();
    let _ = wait_with_timeout(&mut c, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_slurp_drag_grim_wl_copy_png() {
    let rt = TempDir::new("slurp_grim");
    let ctl = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    // ヘッドレス環境では物理マウスが無いため、先にポインタ能力を有効化する
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 50 50", "hibiki: ctl pointer-move");

    // 実際に slurp を起動し、ポインタ移動 -> 左押下 -> ドラッグ -> 左離す で範囲選択する
    let slurp = Command::new("slurp")
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slurp");

    // slurp のオーバーレイレイヤーにフォーカスが移るのを待つ
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: layer-focus "));
    thread::sleep(Duration::from_millis(100));

    // BTN_LEFT = 272, PRESSED = 1, RELEASED = 0
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 100 120", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 1", "hibiki: ctl pointer-button");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 340 270", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 0", "hibiki: ctl pointer-button");

    let slurp_out = slurp.wait_with_output().expect("wait slurp");
    assert!(
        slurp_out.status.success(),
        "slurp failed: {}",
        String::from_utf8_lossy(&slurp_out.stderr)
    );
    let geom = String::from_utf8_lossy(&slurp_out.stdout).trim().to_string();
    assert_eq!(geom, "100,120 241x151", "unexpected slurp geometry: {:?}", geom);

    // 取得した矩形を grim -g で撮影し、wl-copy 経由でクリップボードへ入れ、wl-paste で PNG を検証
    let grim_out = Command::new("grim")
        .args(["-g", &geom, "-"])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .output()
        .expect("run grim");
    assert!(
        grim_out.status.success(),
        "grim failed: {}",
        String::from_utf8_lossy(&grim_out.stderr)
    );
    assert!(grim_out.stdout.starts_with(b"\x89PNG\r\n\x1a\n"), "grim did not output PNG");

    let mut copy = Command::new("wl-copy")
        .args(["--type", "image/png"])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn wl-copy png");
    use std::io::Write;
    copy.stdin.take().unwrap().write_all(&grim_out.stdout).unwrap();
    let copy_status = wait_with_timeout(&mut copy, Duration::from_secs(5));
    assert!(copy_status.success(), "wl-copy png failed: {:?}", copy_status);

    let paste = Command::new("wl-paste")
        .args(["--type", "image/png"])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .output()
        .expect("run wl-paste png");
    assert!(
        paste.status.success(),
        "wl-paste png failed: {}",
        String::from_utf8_lossy(&paste.stderr)
    );
    assert_eq!(paste.stdout, grim_out.stdout, "pasted PNG bytes mismatch");

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_numlock_mods_popup_fullscreen_and_gaps() {
    let rt = TempDir::new("popup_fs_gaps");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(
        rt.path(),
        "",
        &[("HIBIKI_GAPS_INNER", "8"), ("HIBIKI_GAPS_OUTER", "6")],
    );

    // 1) TEST_POPUP=1 のクライアントが xdg_popup を作成・コミット・破棄しても落ちないこと + gaps outer=6 の確認
    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_POPUP", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "popup-ok");

    let info1 = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info1, id1),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 6 6 1908 1068", id1)
    );

    // 2) NumLock(16) + CapsLock(2) が混ざった Mod4+2 (64|16|2 = 82, '2'=50) で ws 2 へ切り替わること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 82 50", "hibiki: ctl key");
    // ws 2 に TEST_REQ_FS=1 のクライアントを出すと request_fullscreen で全画面化されること
    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_REQ_FS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    let id2 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "req-fs-sent");

    let info2 = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info2, id2),
        format!("hibiki: view {} ws 2 float 0 fullscreen 1 geom 1920 0 1920 1080", id2)
    );

    for mut ch in [c1, c2] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_sway_ipc_waybar_workspaces_and_tree() {
    let rt = TempDir::new("sway_ipc");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    // SWAYSOCK ソケットファイルを検出
    let swaysock = fs::read_dir(rt.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.starts_with("hibiki-ipc.") && s.ends_with(".sock"))
                .unwrap_or(false)
        })
        .expect("SWAYSOCK socket not created");

    // 1) swaymsg -t get_workspaces で ws 1, 2, 3 が返ること
    let ws_out = Command::new("swaymsg")
        .args(["-r", "-s", swaysock.to_str().unwrap(), "-t", "get_workspaces"])
        .output()
        .expect("swaymsg get_workspaces");
    assert!(
        ws_out.status.success(),
        "swaymsg get_workspaces failed: {}",
        String::from_utf8_lossy(&ws_out.stderr)
    );
    let compact = |b: &[u8]| -> String {
        String::from_utf8_lossy(b).chars().filter(|c| !c.is_whitespace()).collect()
    };
    let ws_json = compact(&ws_out.stdout);
    assert!(ws_json.contains("\"num\":1") && ws_json.contains("\"focused\":true"), "{}", ws_json);
    assert!(ws_json.contains("\"num\":2") && ws_json.contains("\"visible\":true"), "{}", ws_json);
    assert!(ws_json.contains("\"num\":3"), "{}", ws_json);

    // 2) ws 1 にウィンドウを開き、swaymsg -t get_tree で app_id / name が取れること
    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_APP_ID", "org.wezfurlong.wezterm")
        .env("TEST_TITLE", "Work")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let _id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    let tree_out = Command::new("swaymsg")
        .args(["-r", "-s", swaysock.to_str().unwrap(), "-t", "get_tree"])
        .output()
        .expect("swaymsg get_tree");
    assert!(tree_out.status.success(), "{}", String::from_utf8_lossy(&tree_out.stderr));
    let tree_json = compact(&tree_out.stdout);
    assert!(tree_json.contains("\"app_id\":\"org.wezfurlong.wezterm\""), "{}", tree_json);
    assert!(tree_json.contains("\"name\":\"Work\""), "{}", tree_json);
    // 各出力が独立した output ノードとして current_workspace を持つこと
    assert!(tree_json.contains("\"name\":\"HEADLESS-1\",\"current_workspace\":\"1\""), "{}", tree_json);
    assert!(tree_json.contains("\"name\":\"HEADLESS-2\",\"current_workspace\":\"2\""), "{}", tree_json);
    assert!(tree_json.contains("\"name\":\"HEADLESS-3\",\"current_workspace\":\"3\""), "{}", tree_json);
    // ウィンドウにフォーカスがある ws 1 自身の focused は false であること（Waybar sway/window 互換）
    assert!(
        tree_json.contains("\"num\":1,\"name\":\"1\",\"output\":\"HEADLESS-1\",\"layout\":\"splith\",\"focused\":false"),
        "{}",
        tree_json
    );

    // 2b) 本物の waybar (-l trace) が sway/window (all-outputs: false) で
    //     HEADLESS-1 上の "Work" をフォーカス中ウィンドウとして認識すること
    let wb_cfg_focus = rt.path().join("waybar_focus.json");
    fs::write(
        &wb_cfg_focus,
        r#"{"output":"HEADLESS-1","modules-center":["sway/window"],"sway/window":{"format":"{title}","all-outputs":false}}"#,
    )
    .unwrap();
    let mut bar_focus = Command::new("waybar")
        .args(["-l", "trace", "-c", wb_cfg_focus.to_str().unwrap()])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("SWAYSOCK", &swaysock)
        .env("I3SOCK", &swaysock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn waybar focus");
    thread::sleep(Duration::from_millis(800));
    let _ = bar_focus.kill();
    let bar_focus_out = bar_focus.wait_with_output().expect("wait waybar focus");
    let bar_focus_log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&bar_focus_out.stdout),
        String::from_utf8_lossy(&bar_focus_out.stderr)
    );
    assert!(
        bar_focus_log.contains("node (focused) found Work"),
        "waybar sway/window did not detect focused window:\n{}",
        bar_focus_log
    );

    // 3) swaymsg workspace number 2 で ws 2 に切り替わること
    let sw_out = Command::new("swaymsg")
        .args(["-s", swaysock.to_str().unwrap(), "workspace", "number", "2"])
        .output()
        .expect("swaymsg workspace number 2");
    assert!(sw_out.status.success(), "{}", String::from_utf8_lossy(&sw_out.stderr));

    let ws_out2 = Command::new("swaymsg")
        .args(["-r", "-s", swaysock.to_str().unwrap(), "-t", "get_workspaces"])
        .output()
        .expect("swaymsg get_workspaces after switch");
    let ws_json2 = compact(&ws_out2.stdout);
    assert!(
        ws_json2.contains("\"num\":2,\"name\":\"2\",\"visible\":true,\"focused\":true"),
        "{}",
        ws_json2
    );
    // 空の ws 2 に切り替えたときは GET_TREE 上で ws 2 自身の focused が true になること
    let tree_ws2 = Command::new("swaymsg")
        .args(["-r", "-s", swaysock.to_str().unwrap(), "-t", "get_tree"])
        .output()
        .expect("swaymsg get_tree ws2");
    let tree_ws2_json = compact(&tree_ws2.stdout);
    assert!(
        tree_ws2_json.contains("\"num\":2,\"name\":\"2\",\"output\":\"HEADLESS-2\",\"layout\":\"splith\",\"focused\":true"),
        "{}",
        tree_ws2_json
    );

    // 4) ws 1 に戻してスクラッチパッドへ退避すると __i3_scratch.floating_nodes に載ること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 49", "hibiki: ctl key");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 95", "hibiki: ctl key");
    let tree_out2 = Command::new("swaymsg")
        .args(["-r", "-s", swaysock.to_str().unwrap(), "-t", "get_tree"])
        .output()
        .expect("swaymsg get_tree scratch");
    let tree_json2 = compact(&tree_out2.stdout);
    assert!(tree_json2.contains("\"__i3_scratch\"") && tree_json2.contains("\"scratchpad_state\":\"fresh\""), "{}", tree_json2);

    // 5) 本物の waybar を sway/mode, sway/scratchpad, sway/window 付き設定で起動し
    //    "Socket path is empty" も "Unable to subscribe ipc event" も 0 件であること
    let wb_cfg = rt.path().join("waybar.json");
    fs::write(&wb_cfg, r#"{"modules-left":["sway/mode","sway/scratchpad","sway/window"]}"#).unwrap();
    let mut bar = Command::new("waybar")
        .args(["-c", wb_cfg.to_str().unwrap()])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("SWAYSOCK", &swaysock)
        .env("I3SOCK", &swaysock)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn waybar");
    thread::sleep(Duration::from_millis(800));
    let _ = bar.kill();
    let bar_out = bar.wait_with_output().expect("wait waybar");
    let bar_log = format!(
        "{}\n{}",
        String::from_utf8_lossy(&bar_out.stdout),
        String::from_utf8_lossy(&bar_out.stderr)
    );
    assert!(!bar_log.contains("Socket path is empty"), "waybar failed to connect SWAYSOCK:\n{}", bar_log);
    assert!(!bar_log.contains("Unable to subscribe ipc event"), "waybar failed to subscribe SWAYSOCK:\n{}", bar_log);

    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m19_scenefx_effects_and_pointer_hit() {
    let rt = TempDir::new("scenefx_all");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(
        rt.path(),
        "",
        &[
            ("HIBIKI_GAPS_INNER", "8"),
            ("HIBIKI_GAPS_OUTER", "6"),
            ("HIBIKI_CORNER_RADIUS", "14"),
            ("HIBIKI_BLUR", "1"),
            ("HIBIKI_SHADOW", "1"),
            ("HIBIKI_OPACITY_RULES", "org.wezfurlong.wezterm=0.85;google-chrome=0.90"),
        ],
    );

    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_APP_ID", "org.wezfurlong.wezterm")
        .env("TEST_TITLE", "FX WezTerm")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "deco-mode 2");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "configured 1908 1068");

    // scenefx の WLR_SCENE_NODE_BUFFER (= 3) に対してポインタヒットが正しく届くこと
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 106 106", "hibiki: ctl pointer-move");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "pointer-enter 100 100");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 156 156", "hibiki: ctl pointer-move");
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l == "pointer-motion 150 150");

    // 全画面切替・解除・アンマップでシャドウ・角丸更新がクラッシュしないこと
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    let info_fs = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(find_view_line(&info_fs, id1), format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1920 1080", id1));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    let info_back = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(find_view_line(&info_back, id1), format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 6 6 1908 1068", id1));

    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_focus_follows_mouse_across_monitors() {
    let rt = TempDir::new("ffm_3mon");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    // ws 1 (左モニタ x=0..1920) に c1 を開く
    let mut c1 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c1_rx = spawn_line_reader(c1.stdout.take().unwrap());
    let id1 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c1_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // ws 2 (真ん中モニタ x=1920..3840) に切り替えて c2 を開く -> フォーカスは id2
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    let id2 = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    let info_before = query_info(&ctl, &ctl_sock, &wm_rx);
    assert!(info_before.iter().any(|l| l == &format!("hibiki: focused {}", id2)), "{:?}", info_before);

    // クリックせず、カーソルを左モニタ (x=500, y=500) へ動かすだけで id1 へフォーカスが移ること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 500", "hibiki: ctl pointer-move");
    let info_left = query_info(&ctl, &ctl_sock, &wm_rx);
    assert!(info_left.iter().any(|l| l == &format!("hibiki: focused {}", id1)), "{:?}", info_left);

    // 再び真ん中モニタ (x=2500, y=500) へ動かすだけで id2 へ戻ること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2500 500", "hibiki: ctl pointer-move");
    let info_mid = query_info(&ctl, &ctl_sock, &wm_rx);
    assert!(info_mid.iter().any(|l| l == &format!("hibiki: focused {}", id2)), "{:?}", info_mid);

    for mut ch in [c1, c2] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_ctrl_shift_i_slurp_2nd_monitor_and_data_device_paste() {
    let rt = TempDir::new("t21_ctrl_shift_i");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let extra_cfg = "bindsym Control+Shift+i exec grim -g \"$(slurp)\" - | wl-copy\n";
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), extra_cfg, &[]);

    // 2 枚目モニタ (ws 2) に wl_data_device 対応クライアントを開く
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");
    let mut c2 = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c2_rx = spawn_line_reader(c2.stdout.take().unwrap());
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map "));
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // ポインタ能力を有効化しつつ 2 枚目モニタへ移動
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");

    // Control(4)+Shift(1)=5, 'I'=73 -> bindsym Control+Shift+i 経由で grim -g "$(slurp)" - | wl-copy を起動
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 5 73", "hibiki: ctl key");
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus selection");
    thread::sleep(Duration::from_millis(100));

    // 2 枚目モニタ上で wm_handle_button 経由のドラッグ選択 -> 離す
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 1", "hibiki: ctl pointer-button");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2400 500", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 0", "hibiki: ctl pointer-button");

    // slurp が終了してフォーカスが戻り、一般クライアント c2 に image/png の wl_data_offer が届くこと
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus none");
    wait_for_line(&c2_rx, Duration::from_secs(5), |l| l == "data-offer image/png");

    // wl-paste でも PNG バイト列が取得できること
    let paste = Command::new("wl-paste")
        .args(["--type", "image/png"])
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .output()
        .expect("wl-paste image/png");
    assert!(paste.status.success(), "{}", String::from_utf8_lossy(&paste.stderr));
    assert!(paste.stdout.starts_with(b"\x89PNG\r\n\x1a\n"), "not PNG bytes");

    let _ = c2.kill();
    let _ = wait_with_timeout(&mut c2, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_assign_workspace_and_for_window_fullscreen() {
    let rt = TempDir::new("assign_waydroid");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let extra_cfg = "workspace 4 output HEADLESS-1\n\
                     assign [app_id=\"Waydroid\"] workspace number 4\n\
                     for_window [app_id=\"Waydroid\"] fullscreen enable\n";
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), extra_cfg, &[]);

    // ws 1 にいる状態で app_id="Waydroid" を開くと自動で ws 4 + fullscreen=1 になること
    let mut c = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_APP_ID", "Waydroid")
        .env("TEST_TITLE", "Waydroid")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c_rx = spawn_line_reader(c.stdout.take().unwrap());
    let id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    let info = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info, id),
        format!("hibiki: view {} ws 4 float 0 fullscreen 1 geom 0 0 1920 1080", id)
    );

    let _ = c.kill();
    let _ = wait_with_timeout(&mut c, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_slurp_cross_monitor_drag_release() {
    let rt = TempDir::new("slurp_cross_mon");
    let ctl = build_ctl_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");

    let mut slurp = Command::new("slurp")
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn slurp");

    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus selection");
    thread::sleep(Duration::from_millis(100));

    // モニタ2 (x=2100) で左ボタン押下し、モニタ境界を跨いでモニタ1 (x=1800) へドラッグしてから離す。
    // implicit pointer grab が効いていれば、ボタン解放が押下先サーフェスに届き slurp が確実に終了する。
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 2100 300", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 1", "hibiki: ctl pointer-button");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 1800 500", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 0", "hibiki: ctl pointer-button");

    let status = wait_with_timeout(&mut slurp, Duration::from_secs(5));
    assert!(status.success(), "slurp stuck or failed on cross-monitor drag: {:?}", status);
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l == "hibiki: layer-focus none");

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_drag_release_in_outer_gap_sends_frame_before_leave() {
    let rt = TempDir::new("drag_outer_gap");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(
        rt.path(),
        "",
        &[("HIBIKI_GAPS_OUTER", "18")],
    );

    let mut c = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_PTR_EVENTS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c_rx = spawn_line_reader(c.stdout.take().unwrap());
    wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map "));
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l.starts_with("configured "));

    // ウィンドウ内 (500, 500) で左ボタン押下 -> 画面上の外周余白 (500, 5) へドラッグ -> 左ボタン解放
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 500", "hibiki: ctl pointer-move");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l.starts_with("pointer-enter "));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 1", "hibiki: ctl pointer-button");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "pointer-button 272 1");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 5", "hibiki: ctl pointer-move");
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-button 272 0", "hibiki: ctl pointer-button");

    // 解放後、pointer-leave より前に必ず pointer-button 272 0 と pointer-frame が届くこと
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "pointer-button 272 0");
    let next_ev = wait_for_line(&c_rx, Duration::from_secs(5), |l| {
        l == "pointer-frame" || l == "pointer-leave"
    });
    assert_eq!(
        next_ev, "pointer-frame",
        "expected pointer-frame before pointer-leave on release outside window, got: {}",
        next_ev
    );
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "pointer-leave");

    let _ = c.kill();
    let _ = wait_with_timeout(&mut c, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

#[test]
fn m18_fullscreen_above_top_layer_bar() {
    let rt = TempDir::new("fs_above_bar");
    let ctl = build_ctl_client(rt.path());
    let client_bin = build_wl_pointer_client(rt.path());
    let bar_bin = build_layer_bar_client(rt.path());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(rt.path(), "", &[]);

    // 3 出力に layer=top のバー (height=42) を張る
    let mut bar = Command::new(&bar_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn bar");
    let bar_rx = spawn_line_reader(bar.stdout.take().unwrap());
    let mut seen = [false; 3];
    let deadline = Instant::now() + Duration::from_secs(5);
    while !seen.iter().all(|&b| b) {
        let rem = deadline.saturating_duration_since(Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for all 3 bars: {:?}", seen);
        let line = wait_for_line(&bar_rx, rem, |l| l.starts_with("bar "));
        let idx: usize = line.split_whitespace().nth(1).unwrap().parse().unwrap();
        seen[idx] = true;
    }

    // ws1 にクライアントを配置
    let mut c = Command::new(&client_bin)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .env("TEST_PTR_EVENTS", "1")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let c_rx = spawn_line_reader(c.stdout.take().unwrap());
    let id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| l.starts_with("hibiki: map ")));
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");

    // Mod4+f (64, 'f'=102) でフルスクリーン化 -> layer_tree_top のバーより前面に出ること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "configured 1920 1080");
    let info_fs = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_fs, id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 1 geom 0 0 1920 1080", id)
    );

    // バー領域 (500, 10) にポインタを動かしてもフルスクリーンウィンドウが前面にあるため pointer-enter が届く
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 10", "hibiki: ctl pointer-move");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "pointer-enter 500 10");

    // Mod4+f でフルスクリーン解除 -> views_tree に戻りバーの下に下がること
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 102", "hibiki: ctl key");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "configured 1920 1038");
    let info_norm = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_norm, id),
        format!("hibiki: view {} ws 1 float 0 fullscreen 0 geom 0 42 1920 1038", id)
    );

    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 500", "hibiki: ctl pointer-move");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| {
        l == "pointer-motion 500 458" || l.starts_with("pointer-enter ")
    });
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "pointer-move 500 10", "hibiki: ctl pointer-move");
    wait_for_line(&c_rx, Duration::from_secs(5), |l| l == "pointer-leave");

    for mut ch in [c, bar] {
        let _ = ch.kill();
        let _ = wait_with_timeout(&mut ch, Duration::from_secs(5));
    }
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}

fn build_x11_fs_client(dir: &Path) -> PathBuf {
    let src = dir.join("x11_fs_client.c");
    let bin = dir.join("x11_fs_client");
    fs::write(
        &src,
        r#"
#include <X11/Xlib.h>
#include <X11/Xatom.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/select.h>
#include <unistd.h>

static void send_fs(Display *dpy, Window win, long action) {
    Atom wm_state = XInternAtom(dpy, "_NET_WM_STATE", False);
    Atom wm_fs = XInternAtom(dpy, "_NET_WM_STATE_FULLSCREEN", False);
    XEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = ClientMessage;
    ev.xclient.window = win;
    ev.xclient.message_type = wm_state;
    ev.xclient.format = 32;
    ev.xclient.data.l[0] = action;
    ev.xclient.data.l[1] = (long)wm_fs;
    ev.xclient.data.l[2] = 0;
    ev.xclient.data.l[3] = 1;
    XSendEvent(dpy, DefaultRootWindow(dpy), False,
               SubstructureRedirectMask | SubstructureNotifyMask, &ev);
    XFlush(dpy);
}

int main(void) {
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) { fprintf(stderr, "XOpenDisplay failed\n"); return 1; }
    int screen = DefaultScreen(dpy);
    Window win = XCreateSimpleWindow(
        dpy, RootWindow(dpy, screen), 0, 0, 400, 300, 0,
        BlackPixel(dpy, screen), WhitePixel(dpy, screen));
    XSelectInput(dpy, win, StructureNotifyMask | ExposureMask);
    XStoreName(dpy, win, "x11-fs-test");
    XMapWindow(dpy, win);
    XFlush(dpy);
    printf("mapped\n");
    fflush(stdout);

    int xfd = ConnectionNumber(dpy);
    char line[256];
    int running = 1;
    while (running) {
        while (XPending(dpy)) {
            XEvent ev;
            XNextEvent(dpy, &ev);
            if (ev.type == ConfigureNotify) {
                printf("configured %d %d %d %d\n",
                       ev.xconfigure.x, ev.xconfigure.y,
                       ev.xconfigure.width, ev.xconfigure.height);
                fflush(stdout);
            }
        }
        fd_set rfds;
        FD_ZERO(&rfds);
        FD_SET(xfd, &rfds);
        FD_SET(0, &rfds);
        int nfds = (xfd > 0 ? xfd : 0) + 1;
        struct timeval tv = {0, 50000};
        int r = select(nfds, &rfds, NULL, NULL, &tv);
        if (r > 0 && FD_ISSET(0, &rfds)) {
            if (!fgets(line, sizeof(line), stdin)) break;
            int x, y, w, h, on;
            if (sscanf(line, "resize %d %d %d %d", &x, &y, &w, &h) == 4) {
                XMoveResizeWindow(dpy, win, x, y, (unsigned)w, (unsigned)h);
                XFlush(dpy);
            } else if (sscanf(line, "fs %d", &on) == 1) {
                send_fs(dpy, win, on ? 1 : 0);
            } else if (strncmp(line, "quit", 4) == 0) {
                running = 0;
            }
        }
    }
    XCloseDisplay(dpy);
    return 0;
}
"#,
    )
    .expect("write x11_fs_client.c");
    let st = Command::new("cc")
        .arg(&src)
        .arg("-o")
        .arg(&bin)
        .arg("-lX11")
        .status()
        .expect("cc x11_fs_client");
    assert!(st.success(), "cc x11_fs_client failed");
    bin
}

#[test]
fn m18_xwayland_fullscreen_and_configure_clamp() {
    let rt = TempDir::new("xwayland_fs");
    let ctl = build_ctl_client(rt.path());
    let wl_client = build_wl_pointer_client(rt.path());
    let x11_client = build_x11_fs_client(rt.path());

    let (mut wm, wm_rx, wl, ctl_sock) = spawn_3mon_hibiki(
        rt.path(),
        "",
        &[("HIBIKI_NO_XWAYLAND", "0")],
    );
    let xdisp = wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("XWAYLAND_DISPLAY=")
    })
    .trim_start_matches("XWAYLAND_DISPLAY=")
    .trim()
    .to_string();
    assert!(xdisp.starts_with(':'), "unexpected XWAYLAND_DISPLAY: {}", xdisp);

    // ws 2 (HEADLESS-2: x=1920, y=0, 1920x1080) へ切替 (Mod4+2: mods=64, keysym='2'=50)
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 64 50", "hibiki: ctl key");

    // まず Wayland クライアントを 1 枚置いて ws 2 を 2 分割できる状態にする
    let mut c1 = Command::new(&wl_client)
        .env("XDG_RUNTIME_DIR", rt.path())
        .env("WAYLAND_DISPLAY", &wl)
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn wl client");
    let _c1_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(5), |l| {
        l.starts_with("hibiki: map ")
    }));

    // X11 クライアントを起動 -> ws 2 の右半分 (2880, 0, 960, 1080) にタイル配置される
    let mut x11 = Command::new(&x11_client)
        .env("DISPLAY", &xdisp)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn x11 client");
    let mut x11_in = x11.stdin.take().unwrap();
    let x11_rx = spawn_line_reader(x11.stdout.take().unwrap());
    let x_id = parse_map_id(&wait_for_line(&wm_rx, Duration::from_secs(10), |l| {
        l.starts_with("hibiki: map ")
    }));
    wait_for_line(&x11_rx, Duration::from_secs(5), |l| {
        l == "configured 2880 0 960 1080"
    });

    // タイル配置中に X11 側が 1920x1080 へリサイズ要求しても、タイル枠 (2880, 0, 960, 1080) でクランプされること
    use std::io::Write;
    writeln!(x11_in, "resize 2880 0 1920 1080").unwrap();
    x11_in.flush().unwrap();
    wait_for_line(&x11_rx, Duration::from_secs(5), |l| {
        l == "configured 2880 0 960 1080"
    });
    let info_clamped = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_clamped, x_id),
        format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 2880 0 960 1080", x_id)
    );

    // _NET_WM_STATE_FULLSCREEN 要求 -> ws 2 のモニタ (1920, 0, 1920, 1080) にフルスクリーン配置されること
    writeln!(x11_in, "fs 1").unwrap();
    x11_in.flush().unwrap();
    wait_for_line(&x11_rx, Duration::from_secs(5), |l| {
        l == "configured 1920 0 1920 1080"
    });
    let info_fs = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_fs, x_id),
        format!("hibiki: view {} ws 2 float 0 fullscreen 1 geom 1920 0 1920 1080", x_id)
    );

    // フルスクリーン解除 -> 元のタイル枠 (2880, 0, 960, 1080) へ戻ること
    writeln!(x11_in, "fs 0").unwrap();
    x11_in.flush().unwrap();
    wait_for_line(&x11_rx, Duration::from_secs(5), |l| {
        l == "configured 2880 0 960 1080"
    });
    let info_restored = query_info(&ctl, &ctl_sock, &wm_rx);
    assert_eq!(
        find_view_line(&info_restored, x_id),
        format!("hibiki: view {} ws 2 float 0 fullscreen 0 geom 2880 0 960 1080", x_id)
    );

    let _ = writeln!(x11_in, "quit");
    let _ = x11_in.flush();
    let _ = wait_with_timeout(&mut x11, Duration::from_secs(5));
    let _ = c1.kill();
    let _ = wait_with_timeout(&mut c1, Duration::from_secs(5));
    send_ctl_and_wait(&ctl, &ctl_sock, &wm_rx, "key 65 69", "hibiki: ctl key");
    assert_eq!(wait_with_timeout(&mut wm, Duration::from_secs(5)).code(), Some(0));
}
