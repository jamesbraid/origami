#!/usr/bin/env python3
"""Drives the real origami-gtk app through its automation socket and the
session's own input injection (XTest under Xvfb, wtype under cage), so the app's
key and pointer handling is what is tested. Runs inside the container.

usage: driver.py OUTDIR x11|wayland SCENARIO [app args]

Environment: APP, WORK, ORIGAMI_BIN, plus DISPLAY or WAYLAND_DISPLAY.
Writes OUTDIR/results.json and exits non-zero if any check failed.
"""
import difflib, json, os, re, shutil, signal, socket, subprocess, sys, threading, time

out, mode, scenario = sys.argv[1], sys.argv[2], sys.argv[3]
extra = sys.argv[4:]
app = os.environ["APP"]
work = os.environ["WORK"]
origami = os.environ["ORIGAMI_BIN"]
lib = os.environ.get("LIBRARY") or os.path.join(work, "library")
sock_path = os.path.join(work, "automation.sock")
os.makedirs(out, exist_ok=True)
results = []
failed = []


def check(name, ok, detail=None):
    results.append({"check": name, "ok": bool(ok), "detail": detail})
    print(("PASS " if ok else "FAIL ") + name, "" if ok else json.dumps(detail), flush=True)
    if not ok:
        failed.append(name)
    return ok


def skip(name, why):
    results.append({"check": name, "ok": True, "skipped": why})
    print("SKIP " + name + ": " + why, flush=True)


class App:
    def __init__(self, env=None):
        self.log = open(os.path.join(out, "app.log"), "w")
        if os.path.exists(sock_path):
            os.remove(sock_path)
        self.proc = subprocess.Popen(
            [app, "--library", lib, "--config-dir", os.path.join(work, "config"), "--automation", sock_path] + extra,
            stdout=self.log, stderr=subprocess.STDOUT, env={**os.environ, "ORIGAMI_STOP_ON_CRASH": "1", **(env or {})})
        threading.Thread(target=self.report_crash, daemon=True).start()
        t = time.time()
        self.s = socket.socket(socket.AF_UNIX)
        while True:
            # The file appears when the app binds the socket; until it listens, a connection is refused.
            try:
                self.s.connect(sock_path)
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if self.proc.poll() is not None or time.time() - t > 120:
                    raise SystemExit("app did not start")
                time.sleep(0.1)
        self.f = self.s.makefile("rw")

    def report_crash(self):
        """The app stops itself on a fatal signal: keep and print its stacks and log, then let it die."""
        r = os.waitid(os.P_PID, self.proc.pid, os.WSTOPPED | os.WEXITED | os.WNOWAIT)
        if r.si_code != os.CLD_STOPPED:
            return
        path = os.path.join(out, "backtrace.txt")
        try:
            with open(path, "w") as f:
                subprocess.run(["gdb", "-nx", "-batch", "-iex", "set debuginfod enabled off", "-ex", "thread apply all bt 200", "-p", str(self.proc.pid)],
                               stdin=subprocess.DEVNULL, stdout=f, stderr=subprocess.STDOUT, timeout=120)
            for p in (path, os.path.join(out, "app.log")):
                print("---- " + p, open(p, errors="replace").read(), sep="\n", flush=True)
        except (OSError, subprocess.TimeoutExpired) as e:
            print("no backtrace:", e, flush=True)
        finally:
            self.proc.send_signal(signal.SIGCONT)

    def req(self, line):
        try:
            self.f.write(line + "\n")
            self.f.flush()
            answer = self.f.readline()
        except (BrokenPipeError, ConnectionError):
            answer = ""
        if not answer:
            # The app is gone: say how, so a crash is not a mystery.
            try:
                rc = self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                rc = "still running"
            raise SystemExit("the app stopped answering %r (exit status %s; a negative one is a signal)" % (line, rc))
        return json.loads(answer)

    def state(self):
        for _ in range(3):
            v = self.req("state")
            if "machines" in v:
                return v
            print("state request answered", v, flush=True)
        raise SystemExit("app does not answer state: %s" % v)

    def machine(self, name):
        for m in self.state()["machines"]:
            if m["name"] == name:
                return m

    def wait(self, what, pred, timeout=120, step=0.5):
        t = time.time()
        while time.time() - t < timeout:
            v = pred()
            if v:
                return v
            if self.proc.poll() is not None:
                raise SystemExit("app exited (%s) while waiting for %s" % (self.proc.returncode, what))
            time.sleep(step)
        return None

    def stop(self):
        try:
            self.req("quit")
        except Exception:
            pass
        try:
            self.proc.wait(timeout=60)
        except subprocess.TimeoutExpired:
            self.proc.kill()


def shot(name):
    p = os.path.join(out, name + ".png")
    if mode == "x11":
        subprocess.run(["import", "-window", "root", p], check=False)
    else:
        subprocess.run(["grim", p], check=False)
    return p


def sh(*a):
    return subprocess.run(list(a), capture_output=True, text=True)


def window_ids(title):
    """Visible windows whose title matches `title`. xdotool dies with BadWindow and no ids when a
    window is destroyed mid-search (a dialog just closed), so that is retried."""
    deadline = time.monotonic() + 10
    while True:
        r = sh("xdotool", "search", "--onlyvisible", "--name", title)
        if "BadWindow" not in r.stderr:
            # Exit 1 with nothing on stderr is "no match"; anything else is a real failure.
            if r.returncode not in (0, 1) or (r.returncode == 1 and r.stderr.strip()):
                raise SystemExit("xdotool search for %r failed: %s" % (title, r.stderr.strip()))
            return r.stdout.split()
        if time.monotonic() > deadline:
            raise SystemExit("xdotool search for %r kept failing: %s" % (title, r.stderr.strip()))
        time.sleep(0.05)


def app_window():
    """The newest visible Origami window, waiting for one to appear (X11 only)."""
    if mode != "x11":
        return None
    deadline = time.monotonic() + 15
    while not (ids := window_ids("Origami")):
        if time.monotonic() > deadline:
            raise SystemExit("no visible window titled Origami after 15 s")
        time.sleep(0.1)
    return ids[-1]


def qemu_signal(name, sig):
    """Send `sig` to the QEMU this machine's run record names, not to every QEMU on the host."""
    with open(os.path.join(lib, name, "state", "run.json")) as f:
        os.kill(json.load(f)["qemu_pid"], sig)


def key(*names):
    if mode == "x11":
        r = sh("xdotool", "key", "--clearmodifiers", *names)
    else:
        args = []
        for n in names:
            args += ["-k", n]
        r = sh("wtype", *args)
    return r.returncode == 0


def type_text(text):
    if mode == "x11":
        return sh("xdotool", "type", "--delay", "120", text).returncode == 0
    return sh("wtype", "-d", "120", text).returncode == 0


def pointer_to(x, y, win=None):
    """Move the real pointer to x, y relative to `win`, else the app's last window (X11 only)."""
    if mode != "x11":
        return False
    return sh("xdotool", "mousemove", "--window", win or app_window(), str(int(x)), str(int(y))).returncode == 0


def click(button=1, times=1):
    return mode == "x11" and sh("xdotool", "click", "--repeat", str(times), "--delay", "80", str(button)).returncode == 0


def ppm_to_png(ppm, name):
    p = os.path.join(out, name + ".png")
    sh("convert", ppm, p)
    return p


def read_ppm(path):
    d = open(path, "rb").read()
    m = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", d)
    return int(m[1]), int(m[2]), d[m.end():]


def grab_screen(name):
    """The whole display at device resolution as a PPM: (width, height, RGB, path)."""
    p = os.path.join(out, name + ".ppm")
    cmd = ["import", "-window", "root", "-depth", "8", p] if mode == "x11" else ["grim", "-t", "ppm", p]
    # grim dies of SIGBUS when /dev/shm is briefly full (the guest's picture lives there too).
    for _ in range(5):
        if subprocess.run(cmd).returncode == 0:
            break
        time.sleep(2)
    else:
        raise SystemExit("could not photograph the display: " + " ".join(cmd))
    return read_ppm(p) + (p,)


def steady_pair(a, name, machine, patience=90):
    """The guest's screendump (width, height, RGB, path) and a screenshot taken while the app showed exactly
    that picture: the app's picture can trail QEMU's, so two equal dumps prove nothing about the shot."""
    end = time.time() + patience
    seen = "the app drew a new frame every second"
    while time.time() < end:
        if (a.machine(machine) or {}).get("idle_ms", 0) < 1000:
            time.sleep(0.3)
            continue
        c = a.req("compare %s %s" % (name, machine))
        first = read_ppm(c["ppm"])
        shot_ = grab_screen(name)
        d = a.req("compare %s-after %s" % (name, machine))
        seen = {"app pixels off QEMU's before and after": [c["differing_pixels"], d["differing_pixels"]], "app frame before and after": [c["seq"], d["seq"]]}
        if c["differing_pixels"] == d["differing_pixels"] == 0 and c["seq"] == d["seq"] and read_ppm(d["ppm"]) == first:
            return first + (c["ppm"],), shot_
        time.sleep(0.5)
    raise SystemExit("%s: the picture did not hold still for %d s: %s" % (name, patience, seen))


def align_picture(want, dw, dh, s, sw, ox, oy, rx=24, ry=90):
    """Offset from (ox, oy) at which screenshot `s` best shows the picture `want`; window chrome puts
    it a few pixels off the widget's corner. Coarse score on every offset, fine on the best few."""
    # Strong edges pin the offset in both axes; flat and gradient areas agree at many offsets.
    def edge(x, y):
        a = (y * dw + x) * 3
        return any(max(abs(want[a + k] - want[a + o + k]) for k in range(3)) > 40 for o in (3, -3, dw * 3, -dw * 3))

    edges = [(x, y) for y in range(16, dh - 16, 2) for x in range(16, dw - 17, 2) if edge(x, y)]

    def points(n):
        return edges[::max(1, len(edges) // n)] + [(x, y) for y in range(16, dh - 16, max(1, dh // 8)) for x in range(16, dw - 16, max(1, dw // 8))]

    def score(d, pts):
        t = 0
        for x, y in pts:
            a = ((oy + d[1] + y) * sw + ox + d[0] + x) * 3
            b = (y * dw + x) * 3
            t += max(0, 3 - max(abs(s[a + k] - want[b + k]) for k in range(3)))
        return t

    coarse = points(60)
    fine = points(400)
    offsets = [(dx, dy) for dx in range(-rx, rx + 1) for dy in range(-ry // 3, ry + 1)]
    top = sorted(offsets, key=lambda d: (-score(d, coarse), abs(d[0]) + abs(d[1])))[:8]
    near = {(d[0] + i, d[1] + j) for d in top for i in range(-2, 3) for j in range(-2, 3)}
    return max(near, key=lambda d: (score(d, fine), -abs(d[0]) - abs(d[1])))


def picture_origin(m):
    """Where the machine's picture starts on the display, as far as the window's own coordinates say."""
    f = m["scale_factor"]
    d, s = m["picture"]["device"], m["picture"]["shift"]
    ox, oy = round(m["screen_bounds"][0] * f + d[0] + s[0]), round(m["screen_bounds"][1] * f + d[1] + s[1])
    if mode == "x11":
        info = sh("xwininfo", "-id", app_window()).stdout
        ox, oy = (v + int(re.search(r"Absolute upper-left %s:\s+(-?\d+)" % k, info)[1]) for v, k in ((ox, "X"), (oy, "Y")))
    return ox, oy


def device_pixels_differing(a, name, machine="octane2"):
    """Device pixels on screen over 2 off in a channel (rounding moves 1, smoothing tens) from the
    guest's screendump scaled nearest by the whole step; None when the step is not whole."""
    m = a.machine(machine)
    pic = m["picture"]
    n = round(pic["step"])
    if n < 1 or abs(pic["step"] - n) > 1e-6:
        return None
    (gw, gh, g, _), (sw, sh_, s, _) = steady_pair(a, name, machine)
    want = b"".join(b"".join(g[i:i + 3] * n for i in range(y * gw * 3, (y + 1) * gw * 3, 3)) * n for y in range(gh))
    ox, oy = picture_origin(m)
    dx, dy = align_picture(want, gw * n, gh * n, s, sw, ox, oy)
    ox, oy = ox + dx, oy + dy
    print("picture found at %d,%d on screen, %d,%d from the widget's own coordinates" % (ox, oy, dx, dy), flush=True)
    bad = 0
    for y in range(gh * n):
        got = s[((oy + y) * sw + ox) * 3:((oy + y) * sw + ox + gw * n) * 3]
        exp = want[y * gw * n * 3:(y + 1) * gw * n * 3]
        if got != exp:
            bad += sum(1 for i in range(0, len(exp), 3) if any(abs(got[i + k] - exp[i + k]) > 2 for k in range(3)))
    return bad


def device_pixels_resampled(a, name, machine="octane2"):
    """Fraction of device pixels on screen over 6% off the guest's screendump resized once, bilinear, to
    the picture's rectangle: a picture stretched twice or sized wrong differs along every edge."""
    m = a.machine(machine)
    w, h = m["picture"]["device"][2:]
    (_, _, _, guest_ppm), (sw, sh_, s, shot_ppm) = steady_pair(a, name, machine)
    ref = os.path.join(out, name + "-ref.ppm")
    sh("convert", guest_ppm, "-filter", "triangle", "-resize", "%dx%d!" % (w, h), ref)
    ox, oy = picture_origin(m)
    dx, dy = align_picture(read_ppm(ref)[2], w, h, s, sw, ox, oy)
    print("picture found at %d,%d on screen, %d,%d from the widget's own coordinates" % (ox + dx, oy + dy, dx, dy), flush=True)
    region = os.path.join(out, name + "-region.ppm")
    sh("convert", shot_ppm, "-crop", "%dx%d+%d+%d" % (w, h, ox + dx, oy + dy), "+repage", region)
    r = sh("compare", "-metric", "AE", "-fuzz", "6%", region, ref, "null:")
    return float(r.stderr.split()[0]) / (w * h)


def ocr(png):
    r = sh("tesseract", png, "-", "--psm", "6")
    return r.stdout


# What the PROM's hinv prints for the Octane2: the words that name the machine,
# and the words any hinv has.
HINV_IDENTITY = ("IP30", "R12000")
HINV_OTHER = ("MHZ", "PROCESSOR", "MEMORY", "CACHE", "ETHERNET")
PAUSE_TIP = "Pause the machine (Ctrl+P)"
RESUME_TIP = "Resume the machine (Ctrl+P)"


def _like(word, want, ratio):
    return (abs(len(word) - len(want)) <= 1 and len(want) >= 3
            and difflib.SequenceMatcher(None, word, want).ratio() >= ratio)


def _identity(word, want):
    """The same length, each position equal but one, which may be an OCR mark: IP3@
    is IP30; IP32 and R10000 are not."""
    marks = sum(w != c for w, c in zip(word, want))
    return len(word) == len(want) and marks <= 1 and all(w == c or not w.isalnum() for w, c in zip(word, want))


def hinv_evidence(text):
    """Whether OCR text shows hinv: IP30 or R12000, read tolerantly (under CPU
    limits tesseract gives IP3@ and R1200@), and one other hinv word."""
    words = re.findall(r"[A-Za-z0-9@]+", text.upper())
    ids = {want for want in HINV_IDENTITY for w in words if len(w) >= 4 and _identity(w, want)}
    other = {want for want in HINV_OTHER for w in words if _like(w, want, 0.8)}
    return ids, other


def ocr_hinv(png):
    """OCR of the picture as it is and enlarged in grey, whose text is joined."""
    big = png[:-4] + "-big.png"
    sh("convert", png, "-colorspace", "Gray", "-resize", "200%", "-normalize", big)
    return ocr(png) + "\n" + ocr(big)


def machine_files(d):
    """The text of both of a machine's files: what it is, then where and how it runs here."""
    return "".join(open(os.path.join(d, n)).read() for n in ("machine.toml", "host.toml"))


def create_machine(name, preset="octane2-vpro", extra_args=()):
    create_machine_in(lib, name, preset, extra_args)


def create_machine_in(root, name, preset="octane2-vpro", extra_args=()):
    os.makedirs(root, exist_ok=True)
    d = os.path.join(root, name)
    if not os.path.exists(d):
        r = sh(origami, "create", d, "--preset", preset)
        if r.returncode != 0:
            raise SystemExit("create failed: " + r.stderr)
        if extra_args:
            with open(os.path.join(d, "host.toml"), "a") as f:
                f.write("[engines.qemu]\nextra-args = %s\n" % json.dumps(list(extra_args)))


def screen_centre(a, name):
    m = a.machine(name)
    b = m.get("screen_bounds") if m else None
    if not b:
        return None
    return b[0] + b[2] / 2, b[1] + b[3] / 2


def screen_up(a, name):
    """Wait for the machine's screen, not its console, to show with a size: a click before that lands on nothing."""
    shown = a.wait("the screen", lambda: (m := a.machine(name)) and m["surface"] == "screen" and (m["screen_bounds"] or [0, 0, 0])[2] > 0, 120, 0.5)
    return check("the machine shows its screen", shown, a.machine(name))


def prom_ready(a, name):
    """The PROM has drawn its menu: a gradient, so many colours."""
    def f():
        m = a.machine(name)
        if m and m["state"] in ("Stopped unexpectedly",):
            raise SystemExit("machine %s: %s (see app.log and the machine's runner.log)" % (name, m["state"]))
        # A machine that prints on its console starts there and moves to the screen by itself.
        if not m or m["state"] != "Running" or m["surface"] != "screen" or m["size"][0] == 0 or m["idle_ms"] < 4000:
            return None
        c = a.req("compare prom-ready " + name)
        return c if c.get("colours", 0) > 100 else None
    return a.wait("PROM picture", f, timeout=900, step=3)


def prom_menu(a, name, timeout=600):
    """The PROM's maintenance menu is up (read off the emulator's own
    screendump, so what we wait for is what the guest drew)."""
    last = {}

    def f():
        c = a.req("compare menu-probe " + name)
        if "ppm" not in c:
            return None
        text = ocr(ppm_to_png(c["ppm"], "menu-probe"))
        last["text"] = text
        if "any key to continue" in text:
            key("space")
            return None
        return c if "Start System" in text or "Command Monitor" in text else None
    r = a.wait("PROM menu", f, timeout=timeout, step=5)
    if r is None:
        open(os.path.join(out, "menu-timeout.ocr.txt"), "w").write(last.get("text", ""))
    return r


VPTR = None


def start_vptr():
    """A virtual pointer that outlives single commands (see vptr.rs), so the
    seat has a pointer when the app starts."""
    global VPTR
    path = os.environ.get("VPTR")
    if mode == "x11" or not path or not os.path.exists(path):
        return
    VPTR = subprocess.Popen([path], stdin=subprocess.PIPE, text=True, stdout=open(os.path.join(out, "vptr.log"), "w"), stderr=subprocess.STDOUT)
    time.sleep(1)


def vp(line):
    VPTR.stdin.write(line + "\n")
    VPTR.stdin.flush()
    time.sleep(0.05)


def wayland_pointer(a):
    """Follow and capture under a compositor with pointer constraints, the
    pointer injected through vptr. The output is 1280x720 and the window fills
    it."""
    if VPTR is None:
        skip("pointer checks", "no virtual pointer helper")
        return
    vp("abs 700 350 1280 720")
    time.sleep(0.3)
    n0 = a.machine("octane2")["inputs"]
    for i in range(6):
        vp("abs %d %d 1280 720" % (700 + 20 * i, 350 + 10 * i))
    check("follow: motion reached the guest", a.machine("octane2")["inputs"] > n0)
    a.req("invoke machine.pointer-capture octane2")
    vp("abs 700 350 1280 720")
    vp("click")
    if os.environ.get("COMPOSITOR") == "cage":
        # Cage has no pointer constraints: capture falls back to differencing.
        check("a click captures", a.wait("capture", lambda: a.machine("octane2")["captured"], 5, 0.2) is not None)
        skip("pointer lock", "cage offers no pointer constraints")
        a.req("invoke machine.capture-mouse octane2")
        return
    check("a click captures", a.wait("capture", lambda: a.machine("octane2")["captured"], 5, 0.2) is not None, a.machine("octane2"))
    time.sleep(0.5)
    check("the window system's pointer lock is held", a.machine("octane2")["pointer_locked"], a.machine("octane2"))
    check("the bottom bar says how to release the pointer", a.wait("the words", lambda: a.state()["chrome"]["bottom_bar"]["pointer"] == "Captured, press Ctrl+Alt to release", 5, 0.2) is not None, a.state()["chrome"]["bottom_bar"])
    t0 = a.machine("octane2")["motion_total"]
    vp("move 30 10")
    vp("move -10 -5")
    time.sleep(0.3)
    t1 = a.machine("octane2")["motion_total"]
    got = (t1[0] - t0[0], t1[1] - t0[1])
    check("capture: the guest got the distance the pointer moved", abs(got[0] - 20) <= 2 and abs(got[1] - 5) <= 2, got)
    # A locked pointer has no edge: push far past the output's.
    for _ in range(8):
        vp("move 400 300")
    time.sleep(0.3)
    t2 = a.machine("octane2")["motion_total"]
    far = (t2[0] - t1[0], t2[1] - t1[1])
    check("capture: motion continues past the window edge", far[0] >= 3000 and far[1] >= 2200, far)
    a.req("invoke machine.capture-mouse octane2")
    check("the capture command releases the pointer", a.wait("release", lambda: not a.machine("octane2")["captured"], 5, 0.2) is not None)


def diagnostics_window(a, name=None):
    """The open diagnostics window's report, its Copy Report button clicked
    with a real click, and what lands on the clipboard (X11 only)."""
    shown = lambda: a.state().get("diagnostics")
    got = a.wait("diagnostics window", shown, 30, 0.2)
    if not check("the Diagnostics window opens", got):
        return None
    # The button has a size once the window has been laid out.
    got = a.wait("laid out", lambda: (shown() or {}).get("copy_bounds", [0, 0, 0])[2] > 60 and shown(), 5, 0.2) or got
    # The versions and the host are read off the UI thread; copying before they arrive copies "Reading…".
    got = a.wait("the versions", lambda: "Architecture:" in (shown() or {}).get("report", "") and shown(), 60, 0.2) or got
    wins = window_ids("Diagnostics")
    if wins and got.get("copy_bounds"):
        b = got["copy_bounds"]
        sh("xdotool", "mousemove", "--window", wins[-1], str(int(b[0] + b[2] / 2)), str(int(b[1] + b[3] / 2)))
        click()
        time.sleep(0.5)
        text = a.req("clipboard").get("text")
        # Started's age, the load and the log sizes move on their own; the rest must match.
        steady = lambda t: [l for l in (t or "").strip().splitlines() if not re.match(r"(Started|CPU use|Logs):", l)]
        check("Copy report puts the report on the clipboard", text and steady(text) == steady(shown()["report"]), text)
    else:
        skip("Copy report", "no Diagnostics window or button to click")
    return shown()["report"]


def diagnostics_versions(a, report):
    """The Versions and This computer groups, which every Diagnostics window opens with."""
    # The programs and the host are read off the UI thread, so they arrive after the window.
    report = a.wait("the versions", lambda: (lambda r: r if "Architecture:" in r else None)(a.state()["diagnostics"]["report"]), 60, 0.5) or report
    check("Diagnostics opens with the versions first", report.startswith("Versions\nOrigami "), report)
    check("Diagnostics names QEMU as it names itself", re.search(r"^QEMU \(sgi-origami [^)]+\)$", report, re.M), report)
    check("Diagnostics has the This computer group", "\nThis computer\n" in report and "Architecture:" in report, report)
    check("Diagnostics names the API the renderer draws through", re.search(r"^Renderer:\s+Vulkan$", report, re.M), report)


def diagnostics():
    """The Diagnostics window from the library's row menu, on a stopped machine."""
    if mode != "x11":
        skip("diagnostics", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        # With no machine selected it still opens, with the app's two groups.
        check("nothing is selected", a.state()["selection"] is None, a.state()["selection"])
        a.req("invoke window.diagnostics")
        report = diagnostics_window(a)
        if report:
            diagnostics_versions(a, report)
            check("with no machine there is no machine group", a.state()["diagnostics"]["titles"] == ["Versions", "This computer"], a.state()["diagnostics"]["titles"])
            check("and Show logs is off", a.state()["diagnostics"]["logs_enabled"] is False, a.state()["diagnostics"])
        sh("wmctrl", "-c", "Diagnostics")
        # The menu opens and takes keys a moment after the click on a loaded machine: try the whole
        # gesture up to three times, each waiting for the window.
        for attempt in range(3):
            b = a.state()["chrome"]["rows"][0]["bounds"]
            pointer_to(b[0] + b[2] / 2, b[1] + b[3] / 2)
            click(3)
            a.wait("row menu", lambda: a.state()["chrome"]["row_menu"], 10, 0.2)
            if attempt == 0:
                check("the row menu has Diagnostics", "Diagnostics" in a.state()["chrome"]["row_menu_items"])
            time.sleep(0.5)
            key("Down")
            key("Down")
            key("Return")
            if a.wait("diagnostics window", lambda: a.state().get("diagnostics"), 15, 0.2):
                break
            key("Escape")
        report = diagnostics_window(a, "octane2")
        if report:
            shot("diagnostics")
            diagnostics_versions(a, report)
            check("the machine's group follows the others", a.state()["diagnostics"]["titles"] == ["Versions", "This computer", "octane2"], a.state()["diagnostics"]["titles"])
            check("Show logs waits for a machine that has logs", a.state()["diagnostics"]["logs_enabled"] is False, a.state()["diagnostics"])
            for want in ("Machine:", "octane2", "Engine:", "QEMU (Origami)", "Status:", "Stopped", "Last error:", "none", "Display", "Console:", "Frame updates:"):
                check("report has " + want.strip(), want in report, report)
            # A machine that has not run has its folder, and nothing of a run.
            check("a stopped machine shows its folder and logs", re.search(r"^Machine folder:\s+\S*octane2$", report, re.M) and re.search(r"^Logs:\s+\S", report, re.M), report)
            check("and no run rows or command line", not re.search(r"^(Started|Resets|CPU use):", report, re.M) and not a.state()["diagnostics"]["folds"], a.state()["diagnostics"]["folds"])
        a.req("invoke window.diagnostics octane2")
        time.sleep(0.5)
        n = len(window_ids("Diagnostics"))
        check("the command raises the same window, one for the app", n == 1, n)
        sh("wmctrl", "-c", "Diagnostics")
        check("closing it forgets it", a.wait("closed", lambda: not a.state().get("diagnostics"), 5, 0.2) is not None)
    finally:
        a.stop()


def console():
    """The console window under real input: mouse selection, copy, scrollback,
    and what a key or a paste sends, read back from the window. The PROM's
    power-on diagnostics on the serial line are the output."""
    if mode != "x11":
        skip("console", "needs XTest")
        return
    create_machine("octane2")
    create_machine("other")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        # The first boot sets up the PROM's NVRAM. Changing it then leaves a
        # checksum the PROM rejects, so the next boot prints its power-on
        # diagnostics over the serial line.
        a.req("invoke machine.start octane2")
        check("the first boot reaches the PROM", prom_ready(a, "octane2") is not None)
        a.req("invoke machine.force-quit octane2")
        a.wait("stopped", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
        r = sh(origami, "config", "nvram", "-m", os.path.join(lib, "octane2"), "set", "console=d")
        check("the PROM's NVRAM is changed", r.returncode == 0, r.stderr)
        # The command needs a running machine; the terminal keeps what the guest printed meanwhile.
        a.req("invoke machine.start octane2")
        a.wait("running", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.3)
        # A console that came up by itself has the keyboard but is not in use until the person engages it.
        t = (a.machine("octane2") or {}).get("console_stage") or {}
        check("a console-first machine takes the keyboard without counting as use", t.get("focused") and not t.get("engaged"), t)
        use = lambda: (a.machine("octane2") or {}).get("core_use") or {}
        check("the core hears no use from a console that is only focused", not use().get("focused"), use())
        # The PROM restarts on a key, and the restart ends the console's use for a new run. Hold the
        # emulator so the key is heard and stays heard, instead of racing the poll against the restart.
        qemu_signal("octane2", signal.SIGSTOP)
        try:
            key("a")
            heard = a.wait("typed use", lambda: use().get("focused"), 10, 0.1)
            m = a.machine("octane2")
        finally:
            qemu_signal("octane2", signal.SIGCONT)
        check("typing in the console engages it, and the core hears the focus without the surface moving", heard and m["surface"] == "console", [use(), m["surface"]])
        # The PROM may start the machine over on a key, which begins the console again; let that settle.
        a.wait("the console to settle", lambda: not ((a.machine("octane2") or {}).get("console_stage") or {}).get("engaged"), 20, 0.5)
        # The picture's timing is the machine's own, so the rest of the scenario chooses the console
        # rather than racing the core's switch to the screen; the core's rules have their own tests.
        a.req("surface console octane2")
        a.req("invoke window.console octane2")
        probe = lambda: (a.machine("octane2") or {}).get("console")
        win = lambda: (window_ids("Console") or [None])[-1]
        check("the console window opens", a.wait("console window", lambda: probe() and win(), 15, 0.3) is not None)
        a.req("invoke window.console octane2")
        time.sleep(0.5)
        n = len(window_ids("Console"))
        check("the command raises the same window, one per machine", n == 1, n)
        # A few rows tall, so the diagnostics overflow into scrollback.
        sh("xdotool", "windowsize", "--sync", win(), "700", "90")
        up = a.wait("the diagnostics", lambda: probe() and "Press any key" in probe()["screen"] and probe(), 600, 2)
        check("the guest's output shows in the console", up is not None, probe() and probe()["screen"])
        if not up:
            return

        def settled(secs=5):
            """The screen has stopped changing: output clears a selection."""
            last = [None, time.time()]

            def f():
                t = probe()["screen"]
                if t != last[0]:
                    last[0], last[1] = t, time.time()
                return probe() if time.time() - last[1] >= secs else None
            return a.wait("console to settle", f, 120, 1)

        def at(row, col):
            p = probe()
            b, (cw, ch) = p["bounds"], p["cell"]
            return win(), int(b[0] + (col + 0.5) * cw), int(b[1] + (row + 0.5) * ch)

        p = settled()
        shot("console")
        check("output past the screen builds scrollback", p["history"] > 0, [p["rows"], p["history"], p["bounds"]])
        sh("xdotool", "mousemove", "--window", at(1, 5)[0], *map(str, at(1, 5)[1:]))
        sh("xdotool", "click", "--repeat", "3", "--delay", "100", "4")
        time.sleep(0.3)
        check("the mouse wheel scrolls back", probe()["scrolled"] > 0, probe()["scrolled"])
        sh("xdotool", "click", "--repeat", "20", "--delay", "50", "5")
        time.sleep(0.3)
        check("and forward again", probe()["scrolled"] == 0, probe()["scrolled"])
        # A click gives the window the keyboard (the wheel does not).
        w, x, y = at(1, 5)
        sh("xdotool", "mousemove", "--window", w, str(x), str(y))
        click()
        key("shift+Prior")
        time.sleep(0.3)
        check("Shift+Page Up scrolls back", probe()["scrolled"] > 0, probe()["scrolled"])
        key("shift+Next")
        time.sleep(0.3)
        check("Shift+Page Down returns", probe()["scrolled"] == 0, probe()["scrolled"])

        # Select most of the last line of text with the mouse and copy it. The
        # drag starts inside the line: a press at the window's edge resizes it,
        # and the window's border shifts the pointer by a few pixels.
        lines = probe()["screen"].split("\n")
        row = max(i for i, l in enumerate(lines) if l.strip())
        text = lines[row].rstrip()
        w, x0, y0 = at(row, 2)
        _, x1, y1 = at(row, len(text) - 1)
        sh("xdotool", "mousemove", "--window", w, str(x0), str(y0))
        sh("xdotool", "mousedown", "1")
        time.sleep(0.2)
        for i in range(1, 6):
            sh("xdotool", "mousemove", "--window", w, str(x0 + (x1 - x0) * i // 5), str(y1))
            time.sleep(0.1)
        sh("xdotool", "mouseup", "1")
        time.sleep(0.3)
        shot("console-selected")
        sel = probe()["selected"]
        check("a mouse drag selects the line", bool(sel) and sel in text and len(sel) >= len(text) - 4, [sel, text])
        key("ctrl+shift+c")
        time.sleep(0.3)
        check("Ctrl+Shift+C copies the selection", a.req("clipboard").get("text") == sel, a.req("clipboard"))

        # The machine's area shows its one terminal, and keeps its selection and scrollback across a switch to another machine.
        stage = lambda: (a.machine("octane2") or {}).get("console_stage")
        m = a.machine("octane2")
        check("the machine stays on the console that was chosen", m["surface"] == "console" and m["page"] == "console", [m["surface"], m["page"], m["screen_ready"]])
        a.req("surface console octane2")
        check("opening the Console window engages the console", probe()["focused"] and probe()["engaged"], probe())
        check("the machine's area and the window share one terminal", stage()["received"] == probe()["received"] and stage()["selected"] == sel, [stage(), probe()])
        a.req("open other")
        time.sleep(0.5)
        check("another machine hides the console", not stage()["mapped"], stage())
        a.req("select octane2")
        time.sleep(0.5)
        check("coming back finds the selection where it was", stage()["mapped"] and stage()["selected"] == sel, stage())
        w, x, y = at(1, 5)
        sh("xdotool", "mousemove", "--window", w, str(x), str(y))
        sh("xdotool", "click", "--repeat", "3", "--delay", "100", "4")
        time.sleep(0.3)
        back = stage()["scrolled"]
        check("scrolled back in the shared terminal", back > 0 and probe()["scrolled"] == back, [back, probe()["scrolled"]])
        a.req("select other")
        time.sleep(0.5)
        a.req("select octane2")
        time.sleep(0.5)
        check("coming back finds the scroll position where it was", stage()["scrolled"] == back, [back, stage()["scrolled"]])
        sh("xdotool", "click", "--repeat", "20", "--delay", "50", "5")
        time.sleep(0.3)

        # The toggle raises the open window instead of swapping the surface; the panel puts the console under the screen.
        a.req("invoke view.console octane2")
        check("the toggle shows the screen", a.wait("screen", lambda: a.machine("octane2")["surface"] == "screen" and a.machine("octane2")["toggle"] == "Show console", 10, 0.2) is not None, a.machine("octane2")["toggle"])
        a.req("invoke view.console octane2")
        time.sleep(0.5)
        n = len(window_ids("Console"))
        check("Show console with the window open raises it and leaves the machine on the screen", a.machine("octane2")["surface"] == "screen" and n == 1, [a.machine("octane2")["surface"], n])
        a.req("surface console octane2")
        a.wait("console", lambda: a.machine("octane2")["page"] == "console", 10, 0.2)
        a.req("invoke view.console-panel octane2")
        panel = a.wait("the panel", lambda: a.machine("octane2")["panel"] and a.machine("octane2")["page"] == "screen", 10, 0.2)
        # The page flips at once, but GTK sizes the two halves a frame or more later, and a loaded host takes longer.
        def above():
            m = a.machine("octane2")
            sb, cb = m["screen_bounds"], m["console_stage"]["bounds"]
            return bool(sb and cb and sb[3] > 0 and cb[3] > 0 and sb[1] + sb[3] <= cb[1] + 1 and m["console_stage"]["mapped"])
        laid = a.wait("the panel laid out", above, 15, 0.2)
        check("the console panel shows the screen above the console", panel is not None and laid is not None, [a.machine("octane2")["page"], a.machine("octane2")["screen_bounds"], stage()])
        check("the screen and console toggle is disabled while both show", not a.state()["enabled"]["view.console"], a.state()["enabled"]["view.console"])
        check("the View scales are disabled while the panel hides the screen alone", not any(a.state()["enabled"][c] for c in ("view.fit", "view.actual-size", "view.scale-1x", "view.scale-2x")), a.state()["enabled"])
        shot("console-panel")
        a.req("invoke view.console-panel octane2")
        check("hiding the panel returns to the console", a.wait("console", lambda: a.machine("octane2")["page"] == "console", 10, 0.2) is not None, a.machine("octane2")["page"])
        w, x, y = at(1, 5)
        sh("xdotool", "mousemove", "--window", w, str(x), str(y))
        click()

        # Keys and paste reach the guest; a pasted line end is one carriage return.
        sent0 = probe()["sent"]
        key("a")
        time.sleep(0.3)
        check("a typed key is sent", probe()["sent"] == sent0 + "a", probe()["sent"])
        a.req("clipboard-set " + json.dumps("ls\r\nls\nls\r"))
        key("ctrl+shift+v")
        time.sleep(0.5)
        check("Ctrl+Shift+V pastes with each line end as one carriage return", probe()["sent"] == sent0 + "als\rls\rls\r", repr(probe()["sent"]))
        key("shift+Insert")
        time.sleep(0.5)
        check("Shift+Insert pastes too", probe()["sent"] == sent0 + "a" + "ls\rls\rls\r" * 2, repr(probe()["sent"]))
    finally:
        a.stop()


# The Odyssey draws on the host GPU and lends frames as dma-bufs.
GPU_ARGS = ["-global", "sgi-odyssey.x-gpu=on"]


def first_light(quick=False, gpu=False):
    create_machine("octane2", extra_args=GPU_ARGS if gpu else ())
    start_vptr()
    a = App()
    try:
        s = a.wait("library", lambda: a.state()["library"] and a.state(), 30)
        check("library lists the machine", s and "octane2" in s["library"], s and s["library"])
        shot("01-library")
        a.req("open octane2")
        time.sleep(1)
        st = a.machine("octane2")
        check("selecting shows a Stopped machine", st and st["state"] == "Stopped", st)
        check("start is enabled, power off is not", a.state()["enabled"]["machine.start"] and not a.state()["enabled"]["machine.reset"])
        shot("02-hero")
        r = a.req("invoke machine.start octane2")
        check("start command accepted", r.get("ok"), r)
        # A fast host leaves Starting within a second: look at the header while it lasts.
        cancel = []
        stages = []
        def starting():
            if (a.machine("octane2") or {}).get("state") != "Starting":
                return False
            stages.append(a.req("widget start.stage.emulator").get("mapped") and a.req("widget start.stage.screen").get("mapped"))
            cancel.append(a.state()["chrome"]["power"][0])
            return "Cancel start" in cancel
        saw_starting = a.wait("Starting", starting, 15, 0.05)
        check("the machine shows Starting", saw_starting or bool(cancel), cancel)
        check("while starting the header offers Cancel start, not Force quit", "Cancel start" in cancel, cancel)
        check("the starting page shows the emulator and screen stages", any(stages), stages)
        shot("03-starting")
        c = prom_ready(a, "octane2")
        check("first picture within 15 min", c is not None)
        if not c:
            return
        shot("04-prom")
        check("picture equals QMP screendump (0 pixels differ)", c["differing_pixels"] == 0, c)
        bar = lambda: a.state()["chrome"]["bottom_bar"]
        a.wait("the bottom bar", lambda: bar()["revealed"], 10, 0.2)
        check("the bottom bar shows the picture size and the pointer while running", bar()["revealed"] and bar()["size"] == "%d × %d" % (c["width"], c["height"]) and bar()["pointer"] == "Follows mouse", bar())
        check("the header says Power off and the title the state", a.state()["chrome"]["power"] == ["Power off", False] and a.state()["chrome"]["title"][1] == "Running", [a.state()["chrome"]["power"], a.state()["chrome"]["title"]])
        tips = a.state()["toolbar_tips"]
        check("every toolbar button has a tooltip", bool(tips) and all(tips), tips)
        check("the toolbar offers Pause", a.state()["pause_tip"] == PAUSE_TIP, a.state()["pause_tip"])
        # The engine waits up to 10 s for QEMU's reply and 15 s more for the outcome, so a pause can land 25 s late.
        a.req("invoke machine.pause octane2")
        check("Pause pauses the machine", a.wait("Paused", lambda: a.machine("octane2")["state"] == "Paused", 60, 0.2) is not None, a.machine("octane2")["state"])
        time.sleep(1)
        shot("05-paused")
        check("a paused picture is dimmed and offers Resume", a.req("widget card.resume").get("mapped"), a.req("widget card.resume"))
        check("and its tooltip becomes Resume", a.state()["pause_tip"] == RESUME_TIP, a.state()["pause_tip"])
        a.req("invoke machine.resume octane2")
        check("Resume runs it again", a.wait("Running", lambda: a.machine("octane2")["state"] == "Running", 60, 0.2) is not None, a.machine("octane2")["state"])
        # Power off and Reset ask, with Cancel as the answer Return gives.
        a.req("alerts on")
        for command, heading, buttons in (("machine.stop", "Power off octane2?", ["Cancel", "Power off"]), ("machine.reset", "Reset octane2?", ["Cancel", "Reset"])):
            a.req("invoke %s octane2" % command)
            al = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
            check("%s asks with Cancel as the default" % command, al.get("heading") == heading and al.get("default") == "Cancel" and al.get("buttons") == buttons, al)
            a.req("activate alert.dialog 0")
            a.wait("the alert to go", lambda: not a.req("alert").get("found"), 10, 0.2)
            time.sleep(0.5)
            check("Cancel leaves the machine running", a.machine("octane2")["state"] == "Running", a.machine("octane2")["state"])
        a.req("alerts off")
        if mode == "x11":
            # Closing the window needs wmctrl; under a compositor it would
            # stay open over the app and take the pointer checks' clicks.
            a.req("invoke window.diagnostics octane2")
            w, h = c["width"], c["height"]
            report = diagnostics_window(a, "octane2")
            check("diagnostics: a running machine shows its head and state", report and "Running\n" in report and "%d x %d, picture yes" % (w, h) in report, report)
            check("diagnostics: a machine that has run has logs to show", a.state()["diagnostics"]["logs_enabled"] is True, a.state()["diagnostics"])
            check("diagnostics: the running QEMU names its own version", re.search(r"^Engine:\s+QEMU \(sgi-origami [^)]+\)$", report, re.M), report)
            check("diagnostics: it says when the run started, how often it reset", re.search(r"^Started:\s+\d{4}-\d\d-\d\d \d\d:\d\d:\d\d UTC, ", report, re.M) and re.search(r"^Resets:\s+\d+$", report, re.M), report)
            # The sampler needs two readings of QEMU's /proc entry, so the cores arrive a moment after the window.
            use = a.wait("the CPU use", lambda: re.search(r"^CPU use:\s+(\d+\.\d cores|less than 0\.1 cores)$", a.state()["diagnostics"]["report"], re.M), 6, 0.5)
            check("diagnostics: the CPU use is read from the running QEMU, in cores", use, a.state()["diagnostics"]["report"])
            print("diagnostics: real QEMU %s" % (use.group(0) if use else "no CPU use"))
            check("diagnostics: it lists the folder and the run's logs", re.search(r"^Machine folder:\s+\S*octane2$", report, re.M) and re.search(r"^Logs:\s+.*runner\.log \d+ (B|KB|MB)", report, re.M), report)
            folds = a.state()["diagnostics"]["folds"]
            check("diagnostics: the command line is folded and closed", len(folds) == 1 and folds[0]["title"] == "Command line" and folds[0]["expanded"] is False and "qemu-system" in folds[0]["text"], folds)
            home = os.environ.get("HOME", "")
            check("diagnostics: nothing in the report or the command line names the home folder", len(home) < 2 or (home not in report and home not in folds[0]["text"]), home)
            sh("wmctrl", "-c", "Diagnostics")
        st = a.req("stats")["machines"][0]
        sc = st.get("scanout")
        if sc:
            check("zero-copy: engine copied 0 bytes, app moved 0 CPU pixel bytes",
                  st["engine_copied_bytes"] == 0 and sc["cpu_pixel_bytes"] == 0, st)
            want = ("imported, gpu (dma-buf)",) if gpu else ("vulkan import", "imported, zero-copy (vulkan import)")
            check("zero-copy: the display backend imports", st["backend"] in want, st["backend"])
            if gpu:
                # GPU frames always damage the whole picture.
                check("every GPU frame went by the GPU copy", sc["gpu_frames"] > 0 and sc["cpu_pixel_bytes"] == 0, sc)
                print("gpu-handoff: backend %r, engine_copied_bytes %d, cpu_pixel_bytes %d, gpu_frames %d, differing_pixels %d" % (st["backend"], st["engine_copied_bytes"], sc["cpu_pixel_bytes"], sc["gpu_frames"], c["differing_pixels"]))
            else:
                check("only changed lines copied on the GPU", sc["gpu_bytes"] < sc["full_frame_bytes"], sc)
        else:
            check("copy fallback moved rows, not the full frame", st["rows_copied_fallback"] > 0, st)
        # keyboard through the real controller
        pos = screen_centre(a, "octane2")
        check("screen bounds reported", pos is not None)
        if mode == "x11" and pos:
            pointer_to(*pos)
            click()
            time.sleep(0.5)
        if quick:
            pass
        elif mode != "x11":
            # wtype sends its own keymap's codes, not evdev ones, so the app's
            # hardware-keycode mapping cannot be tested with it.
            skip("keyboard checks", "wtype's virtual keyboard does not use evdev keycodes")
        else:
            menu = prom_menu(a, "octane2")
            check("PROM menu reached", menu is not None)
            # The menu is drawn item by item; keys sent mid-draw are lost.
            a.wait("menu settled", lambda: a.machine("octane2")["idle_ms"] > 3000, 60, 0.5)
            shot("04b-menu")
            before = a.machine("octane2")["inputs"]
            ok = key("5")
            time.sleep(1)
            ok = key("Return") and ok
            if not ok:
                skip("keyboard checks", "this compositor has no virtual keyboard to inject keys with")
            if ok:
                check("keys reached the guest", a.wait("input counted", lambda: a.machine("octane2")["inputs"] > before, 10) is not None)
                time.sleep(8)
                type_text("hinv")
                key("Return")
                time.sleep(10)
                c = a.req("compare hinv octane2")
                check("hinv screen equals QMP screendump", c.get("differing_pixels") == 0, c)
                png = ppm_to_png(c["ppm"], "hinv-qmp")
                text = ocr_hinv(png)
                open(os.path.join(out, "hinv.ocr.txt"), "w").write(text)
                ids, other = hinv_evidence(text)
                check("hinv output on screen (OCR reads IP30 or R12000 and another hinv word)", ids and other, {"ids": sorted(ids), "other": sorted(other), "text": text[-400:]})
        shot("05-after-keys")
        # follow mouse
        if mode != "x11":
            wayland_pointer(a)
        if mode == "x11" and pos:
            n0 = a.machine("octane2")["inputs"]
            check("default pointer mode is follow", a.machine("octane2")["pointer"] == "follow", a.machine("octane2"))
            for dx in range(0, 120, 20):
                pointer_to(pos[0] + dx, pos[1] + dx / 2)
                time.sleep(0.05)
            check("follow: motion reached the guest", a.machine("octane2")["inputs"] > n0)
            # capture
            a.req("invoke machine.pointer-capture octane2")
            check("capture mode set", a.machine("octane2")["pointer"] == "capture")
            pointer_to(*pos)
            click()
            # The press reaches the app through the X server; on a loaded host it can arrive after 0.5 s.
            check("a click captures", a.wait("capture", lambda: a.machine("octane2")["captured"], 10, 0.1) is not None)
            n0 = a.machine("octane2")["inputs"]
            check("the window system's pointer lock is held", a.machine("octane2")["pointer_locked"])
            t0 = a.machine("octane2")["motion_total"]
            sh("xdotool", "mousemove_relative", "--", "30", "10")
            time.sleep(0.3)
            sh("xdotool", "mousemove_relative", "--", "-10", "-5")
            time.sleep(0.3)
            check("capture: relative motion reached the guest", a.machine("octane2")["inputs"] > n0)
            t1 = a.machine("octane2")["motion_total"]
            got = (t1[0] - t0[0], t1[1] - t0[1])
            check("capture: the guest got the distance the pointer moved", abs(got[0] - 20) <= 2 and abs(got[1] - 5) <= 2, got)
            # Fast motion: forty moves in one xdotool call arrive back to back,
            # before each warp lands. Each must be counted once.
            t0 = a.machine("octane2")["motion_total"]
            burst = ["mousemove_relative", "--", "25", "0"] * 40
            sh("xdotool", *burst)
            time.sleep(0.5)
            t1 = a.machine("octane2")["motion_total"]
            got = (t1[0] - t0[0], t1[1] - t0[1])
            check("capture: a burst of fast motion is counted once (1000 across)", abs(got[0] - 1000) <= 5 and abs(got[1]) <= 3, got)
            # The pointer may not reach a window edge: push far past it.
            for _ in range(8):
                sh("xdotool", "mousemove_relative", "--", "400", "300")
                time.sleep(0.1)
            mx, my = [int(v.split("=")[1]) for v in sh("xdotool", "getmouselocation", "--shell").stdout.split()[:2]]
            g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", app_window()).stdout.split() if "=" in l)
            wx, wy, ww, wh = int(g["X"]), int(g["Y"]), int(g["WIDTH"]), int(g["HEIGHT"])
            check("capture: the pointer stays inside the window", wx <= mx < wx + ww and wy <= my < wy + wh, [mx, my, wx, wy, ww, wh])
            shot("06-captured")
            sh("xdotool", "keydown", "ctrl", "keydown", "alt")
            time.sleep(0.3)
            sh("xdotool", "keyup", "alt", "keyup", "ctrl")
            time.sleep(0.5)
            check("Ctrl+Alt releases the pointer", a.wait("release", lambda: not a.machine("octane2")["captured"], 5, 0.2) is not None, a.machine("octane2"))
            check("no key stays down after release", a.req("release-keys octane2").get("released") == 0)
            # The core counts what it has sent down. A key held now shows up...
            pointer_to(*pos)
            click()
            sh("xdotool", "keydown", "a")
            time.sleep(0.3)
            held = a.req("release-keys octane2").get("released")
            sh("xdotool", "keyup", "a")
            check("the core sees a held key", held >= 1, held)
            # ...and one held while focus leaves is released by the app itself.
            pointer_to(*pos)
            click()
            sh("xdotool", "keydown", "a")
            time.sleep(0.3)
            a.req("invoke app.preferences")
            time.sleep(1)
            left = a.req("release-keys octane2").get("released")
            sh("xdotool", "keyup", "a")
            check("a key held while focus leaves is released", left == 0, left)
            key("Escape")
        if mode == "x11":
            # The CPU panel: CPU load in the main menu shows it, and the
            # numbers arrive twice a second once two readings exist.
            a.req("invoke view.cpu-load octane2")
            got = a.wait("CPU rows", lambda: (a.machine("octane2")["cpu_panel"]["rows"] or None), 20, 0.5)
            panel = a.machine("octane2")["cpu_panel"]
            check("CPU load shows one bar per CPU", panel["visible"] and got and [r[0] for r in got] == [0], panel)
            check("each bar's user, system and spare time are percentages that fill it", all(min(r[1:]) >= 0 and abs(sum(r[1:]) - 100) < 0.1 for r in got or []), panel)
            check("the legend names user, sys and spare", panel["legend"] == ["user", "sys", "spare"], panel)
            check("the panel is titled as measured on the host", panel["title"] == "Emulated CPU load, measured on the host, not the guest")
            shot("cpu-panel")
            a.req("invoke view.cpu-load octane2")
            time.sleep(0.5)
            check("CPU load again hides it", not a.machine("octane2")["cpu_panel"]["visible"])
        if quick:
            return
        # Idle: the PROM's command monitor is static, so the app should cost
        # next to nothing and present nothing.
        time.sleep(3)
        s0, f0 = a.req("stats"), a.machine("octane2")["seq"]
        time.sleep(30)
        s1 = a.req("stats")
        used = s1["cpu_s"] - s0["cpu_s"]
        moved = a.machine("octane2")["seq"] - f0
        if moved == 0:
            check("idle: under 1% of one core over 30 s with a still picture", used < 0.3, {"cpu_s_used": used})
        else:
            # The guest was still drawing, so judge the cost of a frame: the
            # plan's floor is 0.5 ms of app CPU per presented frame at p95.
            p95 = s1["machines"][0]["pump_us"]["p95"]
            check("busy: app CPU per presented frame p95 within 0.5 ms", p95 <= 500, {"p95_us": p95, "frames": moved})
        st = a.req("stats")
        json.dump(st, open(os.path.join(out, "stats.json"), "w"), indent=1)
        print(json.dumps(st)[:1500])
    finally:
        a.stop()


def qmp(machine_dir, command, **arguments):
    """One QMP command to a running machine; the reply."""
    import socket
    path = json.load(open(os.path.join(machine_dir, "state", "run.json")))["qmp_socket"]
    with socket.socket(socket.AF_UNIX) as c:
        c.settimeout(10)
        c.connect(path)
        f = c.makefile("rw")
        f.readline()
        for cmd in ({"execute": "qmp_capabilities"}, {"execute": command, "arguments": arguments}):
            f.write(json.dumps(cmd) + "\n")
            f.flush()
            reply = json.loads(f.readline())
        return reply


def qmp_inserted(machine_dir):
    """The file in each drive of a running machine, as QEMU's query-block says."""
    return [(b.get("inserted") or {}).get("file", "") for b in qmp(machine_dir, "query-block")["return"]]


def new_machine(a, name, disk, picks=(), place=None):
    """New Machine through its real controls; returns once the machine is listed."""
    a.req("invoke machine.new")
    ok = lambda r: r.get("ok")
    radio = {"Empty disk": "install", "Your own image": "image", "No disk": "none", "Ready-made disk": "ready"}[disk]
    a.wait("the dialog", lambda: a.req("widget new.disk." + radio).get("found"), 30, 0.5)
    # A ready-made disk, once offered, is the default; let it arrive so the pick below sticks.
    a.wait("the ready-made disk", lambda: a.req("widget new.disk.ready").get("mapped"), 20, 0.5)
    a.wait("the choice", lambda: ok(a.req("activate new.disk." + radio)), 30, 0.5)
    for path in picks:
        a.req("pick " + path)
        a.req("activate new.image")
    if place:
        a.wait("the choices", lambda: ok(a.req("activate disk.place " + place)), 30, 0.5)
    note = a.wait("the note", lambda: a.req("activate disk.note").get("text") or None, 90, 0.5) or "" if picks else ""
    a.req("activate new.name " + name)
    a.wait("Create", lambda: ok(a.req("activate new.create")), 30, 0.5)
    listed = a.wait("created", lambda: name in a.state()["library"], 120, 0.5)
    # The machine is listed before its disk is made; the dialog closes when that is done.
    a.wait("the dialog to close", lambda: "no widget" in str(a.req("activate disk.note")), 180, 0.5)
    # An empty disk opens the install assistant; these checks are not about it.
    if radio == "install":
        a.wait("the assistant", lambda: a.req("widget install.window").get("found"), 20, 0.5)
        a.req("activate install.window")
        a.wait("the assistant to close", lambda: not a.req("widget install.window").get("found"), 20, 0.5)
    return listed, note


def disks(a):
    """Disks in New Machine and Settings, through the real controls."""
    fixture = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tests", "fixtures", "machines", "disk-irix-6.5.30.img")
    fixture = os.path.abspath(fixture)
    toml = lambda n: machine_files(os.path.join(lib, n))
    made, _ = new_machine(a, "emptybox", "Empty disk")
    check("an empty disk is made with the machine", made is not None and "drives/system" in toml("emptybox"), toml("emptybox")[-300:])
    kept, note = new_machine(a, "copybox", "Your own image", [fixture])
    check("copying says the original is safe", "keeps your original safe" in note, note)
    check("a copied image is kept in the machine's folder", kept is not None and "drives/disk-irix-6.5.30.img" in toml("copybox") and os.path.exists(os.path.join(lib, "copybox", "drives", "disk-irix-6.5.30.img")), toml("copybox")[-300:])
    tips = lambda: [r["tooltip"] or "" for r in a.state()["chrome"]["row_names"]]
    check("the library row's description names the OS on the disk", a.wait("the description", lambda: any("IRIX 6.5.30" in t for t in tips()), 60, 0.5) is not None, tips())
    _, note = new_machine(a, "placebox", "Your own image", [fixture], "Use it where it is")
    text = toml("placebox")
    check("an image used in place warns that IRIX writes into the file", "IRIX will write into this file" in note, note)
    check("an image used in place stays where it is", fixture in text and not os.path.exists(os.path.join(lib, "placebox", "drives", os.path.basename(fixture))), text[-300:])
    # The CD: attach one while stopped, swap it while the machine runs.
    cds = [os.path.join(work, n) for n in ("one.iso", "two.iso")]
    for c in cds:
        open(c, "wb").write(bytes(2048))
    a.req("invoke machine.settings octane2")
    a.req("pick " + cds[0])
    a.wait("the CD row", lambda: a.req("activate drive.insert-cd").get("ok"), 30, 0.5)
    check("a CD image is attached in Settings", a.wait("the file", lambda: "one.iso" in toml("octane2"), 30, 0.5), toml("octane2")[-300:])
    closed = []
    def none_left():
        if a.req("activate settings.dialog").get("ok"):
            closed.append(1)
            return False
        return bool(closed)
    a.wait("the dialog to close", none_left, 30, 0.5)
    a.req("invoke machine.start octane2")
    # Starting has no session or run record yet, so a CD change then is refused as an edit.
    a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
    time.sleep(5)
    a.req("invoke machine.settings octane2")
    a.req("pick " + cds[1])
    a.wait("Change CD", lambda: a.req("activate drive.cd.change").get("ok"), 30, 0.5)
    swapped = a.wait("QEMU", lambda: any(f.endswith("two.iso") for f in qmp_inserted(os.path.join(lib, "octane2"))), 30, 1)
    check("the CD is swapped while the machine runs", swapped, qmp_inserted(os.path.join(lib, "octane2")))
    drive = lambda: " ".join((r["subtitle"] or "") for r in a.req("rows drive.row.cdrom").get("rows", []))
    def only_row(has):
        # One snapshot, and only once the dialog a change replaces is gone: its Eject button would otherwise take the click.
        rows = a.req("rows drive.row.cdrom").get("rows", [])
        return len(rows) == 1 and has(rows[0]["subtitle"] or "")
    shown = a.wait("the Drives list", lambda: only_row(lambda s: "two.iso" in s), 30, 0.5)
    check("the Drives list shows the swapped disc", shown, drive())
    a.wait("Eject", lambda: a.req("activate drive.cd.eject").get("ok"), 30, 0.5)
    ejected = a.wait("QEMU", lambda: not any(f.endswith(".iso") for f in qmp_inserted(os.path.join(lib, "octane2"))), 30, 1)
    check("the CD is ejected while the machine runs", ejected, qmp_inserted(os.path.join(lib, "octane2")))
    empty = a.wait("the Drives list", lambda: only_row(lambda s: ".iso" not in s), 30, 0.5)
    check("the Drives list shows the CD drive empty", empty, drive())
    closed.clear()
    a.wait("the dialog to close", none_left, 30, 0.5)
    a.req("invoke machine.force-quit octane2")
    a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)


def settings():
    """Edits go through the core: a stopped machine takes them and its file
    changes; a running one refuses."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        read = lambda: machine_files(os.path.join(lib, "octane2"))
        r = a.req("change memory 512")
        check("memory changes on a stopped machine", r.get("ok") and "512" in read(), r)
        r = a.req("change network private")
        check("network mode changes", r.get("ok") and 'mode = "private"' in read(), r)
        r = a.req("change forward ssh 2222 22")
        check("a port forward is added", r.get("ok") and "2222" in read(), r)
        # The console line goes through the Settings dialog's own combo.
        a.req("invoke machine.settings octane2")
        activate = lambda v: a.wait("the dialog", lambda: a.req("activate settings.console " + v).get("ok"), 30, 0.5)
        # An earlier edit rebuilds the dialog, and a pick made on the old one is lost: pick again until the file shows it.
        def pick(v, done):
            def f():
                if done():
                    return True
                a.req("activate settings.console " + v)
                time.sleep(1)
                return done()
            return a.wait("the file", f, 60, 0.5)
        activate("Serial port B (IOC3)")
        chosen = pick("Serial port B (IOC3)", lambda: 'console = "ioc3_b"' in read())
        check("the console line is chosen in Settings", chosen, read()[:400])
        activate("Serial port A (IOC3) (default)")
        cleared = pick("Serial port A (IOC3) (default)", lambda: "console =" not in read())
        check("the default line clears the console choice", cleared, read()[:400])
        # GPU-accelerated graphics is the Graphics page's switch; the file keeps host-gpu while it is on.
        def gpu(v, done):
            def f():
                if done():
                    return True
                a.req("activate settings.gpu " + v)
                time.sleep(1)
                return done()
            return a.wait("the file", f, 60, 0.5)
        check("GPU-accelerated graphics is switched on in Settings", gpu("on", lambda: "host-gpu = true" in read()), read()[:400])
        check("switching it off clears the file's choice", gpu("off", lambda: "host-gpu" not in read()), read()[:400])
        # A refused edit puts the switch back: the core turns it down while the file names another engine.
        host_path = os.path.join(lib, "octane2", "host.toml")
        saved = open(host_path).read()
        open(host_path, "w").write(saved.replace('engine = "qemu"', 'engine = "iris"'))
        a.wait("the dialog", lambda: a.req("activate settings.gpu on").get("ok"), 30, 0.5)
        back = a.wait("the switch", lambda: a.req("widget settings.gpu").get("active") is False, 30, 0.5)
        check("a refused GPU-accelerated graphics edit leaves the switch off", back and "host-gpu" not in read(), a.req("widget settings.gpu"))
        open(host_path, "w").write(saved)
        # An edit rebuilds the dialog; wait until its build count settles before the next one.
        def quiet():
            last, since = None, time.time()
            while time.time() - since < 2:
                now = a.state()["settings_builds"]
                if now != last:
                    last, since = now, time.time()
                time.sleep(0.4)
            return last
        def act(cmd):
            quiet()
            got = {}
            def once():
                got.update(a.req("activate " + cmd))
                return got.get("ok")
            a.wait("the widget", once, 30, 0.5)
            r = dict(got)
            quiet()
            return r
        act("settings.network.tap")
        check("choosing Bridged only opens its fields", 'mode = "tap"' not in read(), read()[-300:])
        r = act("network.device tap0")
        bridged = a.wait("the file", lambda: 'mode = "tap"' in read() and 'interface = "tap0"' in read(), 30, 0.5)
        check("Bridged and its tap device are set in Settings", bridged, [r, read()[-300:]])
        check("the Ethernet address is the one the machine ID makes", 'mac = "08:00:69:e1:' in read(), read()[-300:])
        act("settings.network.user")
        check("Shared (NAT) applies and drops the tap device", 'mode = "user"' in read() and "tap0" not in read(), read()[-300:])
        act("network.subnet 10.42.0.0/24")
        moved = a.wait("the file", lambda: "10.42.0.0/24" in read(), 30, 0.5)
        check("the private subnet is moved in Settings", moved, read()[-300:])
        quiet()
        builds = a.state()["settings_builds"]
        r = act("network.subnet 8.8.8.0/24")
        check("a public subnet is refused and the file keeps the old one",
              r.get("ok") and "8.8.8.0" not in read() and "10.42.0.0/24" in read() and a.state()["settings_builds"] == builds, [r, read()[-300:]])
        # A folder is shared through the Shared folders page and its name sheet; a bad name is refused.
        a.req("pick " + lib)
        act("share.add-folder")
        act("share.name src")
        act("share.add")
        check("a folder is shared through Settings", 'name = "src"' in read(), read()[-300:])
        check("the shared folder's row carries its mount commands", act("share.mount.src").get("ok"), read()[-300:])
        a.req("pick " + lib)
        act("share.add-folder")
        act("share.name a/b")
        act("share.add")
        check("a bad share name is refused", 'name = "a/b"' not in read(), read()[-300:])
        # The dialog is rebuilt after each edit: close until none is left.
        closed = []
        def none_left():
            if a.req("activate settings.dialog").get("ok"):
                closed.append(1)
                return False
            return bool(closed)
        a.wait("the dialog to close", none_left, 30, 0.5)
        r = a.req("change memory 99999")
        check("a memory size the machine does not take is refused", "error" in r, r)
        disks(a)
        a.req("invoke machine.new")
        time.sleep(2)
        png = shot("new-machine")
        # A single engine's row is greyed out: darken light text for the OCR.
        sh("convert", png, "-colorspace", "Gray", "-threshold", "75%", os.path.join(out, "new-machine-bw.png"))
        text = ocr(os.path.join(out, "new-machine-bw.png"))
        check("New Machine asks for an engine", "Engine" in text, text[-300:])
        # Pick iris from the Engine list and create a machine on it.
        key("Return")
        time.sleep(0.5)
        key("Down")
        key("Return")
        time.sleep(1)
        focused = a.wait("the name field", lambda: a.req("focus new.name").get("ok"), 30, 0.5)
        a.req("activate new.name irisbox")
        a.req("activate new.disk.none")
        # Create stays greyed until the name is in and the machine preview is made; a key sent sooner is lost.
        ready = a.wait("Create to be enabled", lambda: a.req("widget new.create").get("sensitive"), 30, 0.5)
        shot("new-machine-iris")
        ready = check("Create is enabled for the iris machine", focused and ready, a.req("widget new.create"))
        if ready:
            key("Return")
        listed = a.wait("created", lambda: "irisbox" in a.state()["library"], 120, 1) if ready else None
        check("a machine is created on the iris engine", listed is not None, a.state()["library"])
        text = machine_files(os.path.join(lib, "irisbox")) if listed else ""
        check("its machine file names the iris engine", "iris" in text, text[:300])
        a.req("invoke machine.settings octane2")
        time.sleep(3)
        shot("settings")
        key("Escape")
        a.req("invoke machine.start octane2")
        # Starting has no session yet, so Force quit then stops nothing.
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        r = a.req("change memory 256")
        check("a running machine refuses an edit", "error" in r and "512" in read(), r)
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
        # The core may still be finishing the stop when the state first reads Stopped.
        r = {}
        def edited():
            r.update(a.req("change memory 256"))
            return r.get("ok")
        a.wait("the edit", edited, 30, 1)
        check("it takes the edit again once stopped", r.get("ok") and "256" in read(), [r, a.machine("octane2")])
    finally:
        a.stop()


def modules():
    """The bricks of an Origin 3200 are added, moved and taken out in Settings."""
    create_machine("o3200", "origin3200")
    if "no modules to list" in sh(origami, "config", "modules", "-m", os.path.join(lib, "o3200")).stdout:
        return skip("modules", "this QEMU lists none")
    a = App()
    read = lambda: open(os.path.join(lib, "o3200", "machine.toml")).read()
    row = lambda at: a.req("widget module.row." + at).get("found")
    act = lambda what: a.wait(what, lambda: a.req("activate " + what).get("ok"), 30, 0.5)
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open o3200")
        a.req("invoke machine.settings o3200")
        a.wait("the modules", lambda: row("001i14"), 60, 0.5)
        act("prefs.page.modules")
        act("module.add")
        for entry in ("module.type I-brick", "module.at 001i11"):
            act(entry)
        time.sleep(1)
        shot("modules-add")
        act("module.done")
        added = a.wait("the brick", lambda: 'at = "001i11"' in read() and row("001i11"), 60, 0.5)
        check("a brick is added in Settings", added, read())
        check("and the Modules page stays open", "001i11" in json.dumps(a.req("audit settings.dialog").get("labels", [])), a.req("audit settings.dialog").get("labels"))
        time.sleep(1)
        shot("modules")
        act("module.row.001i11")
        act("module.at 001i17")
        act("module.done")
        moved = a.wait("the move", lambda: 'at = "001i17"' in read() and row("001i17"), 60, 0.5)
        check("and moved", moved and "001i11" not in read(), read())
        act("cable.add")
        act("cable.from 001c04/")
        act("module.done")
        texts = lambda: [r["subtitle"] for r in a.req("rows module.row").get("rows", [])]
        said = a.wait("the refusal", lambda: any("cable" in text or "itself" in text for text in texts()), 60, 0.5)
        check("a cable from a port to itself is refused on its module's row", said and "[[cable]]" not in read(), texts())
        shot("modules-refused")
        a.req("alerts on")
        act("module.remove.001i17")
        asked = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        check("taking a brick out asks first", "001i17" in json.dumps(asked) and "001i17" in read(), asked)
        shot("modules-remove")
        a.req("activate alert.dialog 1")
        gone = a.wait("the page", lambda: "001i17" not in read() and row("001i14") and not row("001i17"), 60, 0.5)
        check("and taken out", gone, read())
    finally:
        a.stop()


def engines():
    """The engine is chosen in Settings, and a machine starts with stand-ins only once they are accepted."""
    create_machine("octane2")
    create_machine("o2", "o2")
    a = App()
    engine = lambda: re.search('^engine = "(.*)"', machine_files(os.path.join(lib, "octane2")), re.M).group(1)
    radio = lambda name: a.req("widget settings.engine." + name)
    def close():
        gone = lambda: not a.req("widget settings.dialog").get("found")
        a.wait("the dialog to close", lambda: gone() or (a.req("activate settings.dialog"), time.sleep(1), gone())[2], 30, 0.5)
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open o2")
        a.req("invoke machine.settings o2")
        a.wait("the engines", lambda: radio("iris").get("found"), 30, 0.5)
        rows = {r["name"]: r["subtitle"] for r in a.req("rows settings.engine-row").get("rows", [])}
        check("an engine that cannot run the machine is greyed out and says why",
              radio("iris").get("sensitive") is False and "no processor module" in rows.get("settings.engine-row.iris", ""), rows)
        check("the machine's own engine is chosen", radio("qemu").get("active") and radio("qemu").get("sensitive"), radio("qemu"))
        shot("engines-o2")
        close()
        a.req("open octane2")
        a.req("invoke machine.settings octane2")
        for name in ("iris", "qemu"):
            a.wait("the engine", lambda: radio(name).get("active") is False and a.req("activate settings.engine." + name).get("ok"), 30, 0.5)
            moved = a.wait("the file", lambda: engine() == name, 30, 0.5)
            shown = a.wait("the dialog", lambda: radio(name).get("active"), 30, 0.5)
            check("choosing " + name + " moves the machine to it", moved and shown, [engine(), radio(name)])
        time.sleep(1)
        close()
        file = os.path.join(lib, "octane2", "machine.toml")
        disk = os.path.join(work, "shared.img")
        with open(disk, "wb") as f:
            f.truncate(2 << 30)  # all holes, and long enough to copy that Cancel can be pressed
        plain = open(file).read()
        part = '\n[[part]]\nat = "processor/0"\nrevision = "9.9"\n'
        with open(file, "a") as f:
            f.write(part)
        a.req("alerts on")
        a.req("invoke machine.settings octane2")
        a.wait("the button", lambda: a.req("activate settings.stand-ins.iris").get("ok"), 30, 0.5)
        asked = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        check("starting with another engine's stand-ins says the machine stays there", "it moves to Iris and stays there" in json.dumps(asked), asked)
        a.req("activate alert.dialog 0")
        a.wait("the alert to go", lambda: not a.req("alert").get("found"), 10, 0.2)
        a.req("alerts off")
        time.sleep(1)
        close()
        with open(file, "w") as f:
            f.write(plain)
        r = sh(origami, "drive", "attach", "-m", os.path.join(lib, "octane2"), disk, "--type", "disk", "--target", "2", "--overlay")
        check("a disk with its changes kept apart is attached", r.returncode == 0, r.stderr)
        plain = open(file).read()
        with open(file, "a") as f:
            f.write(part)
        recorded = open(file).read()
        a.req("alerts on")
        a.req("invoke machine.settings octane2")
        a.wait("the button", lambda: a.req("activate settings.stand-ins.qemu").get("ok"), 30, 0.5)
        asked = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        words = json.dumps(asked)
        check("starting with stand-ins names the parts first", "processor 0" in words, asked)
        check("starting on its own engine does not say the machine moves", "For this run IRIX sees" in words and "stays there" not in words, asked)
        shot("engines-stand-ins")
        a.req("activate alert.dialog 1")
        # The first start with --overlay reads the whole image.
        up = a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 300, 0.5)
        check("accepting them starts the machine and leaves its file alone", up and open(file).read() == recorded, a.machine("octane2"))
        a.req("alerts off")
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)

        with open(file, "w") as f:
            f.write(plain)
        a.req("alerts on")
        a.req("invoke machine.settings octane2")
        a.wait("the button", lambda: a.req("activate settings.fold.iris").get("ok"), 30, 0.5)
        asked = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        check("moving with changes kept apart from a disk asks first", "Iris" in json.dumps(asked), asked)
        shot("engines-fold")
        a.req("activate alert.dialog 1")
        a.wait("the alert to go", lambda: not a.req("alert").get("found"), 10, 0.2)
        a.wait("the copy", lambda: a.req("widget settings.fold.cancel").get("found"), 30, 0.2)
        a.req("invoke app.quit")
        asked = a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        check("quitting during a copy asks first", "being copied" in json.dumps(asked) and "octane2" in json.dumps(asked), asked)
        a.req("activate alert.dialog 0")
        a.wait("the alert to go", lambda: not a.req("alert").get("found"), 10, 0.2)
        a.wait("Cancel", lambda: a.req("activate settings.fold.cancel").get("ok"), 10, 0.2)
        a.wait("the page again", lambda: a.req("widget settings.fold.iris").get("found") and not a.req("widget settings.fold.cancel").get("found"), 30, 0.5)
        folder = os.path.join(lib, "octane2", "drives")
        left = [name for name in os.listdir(folder) if "fold" in name]
        check("Cancel stops the copy and changes no disk", open(file).read() == plain and not left and engine() == "qemu", left)
        a.wait("the button", lambda: a.req("activate settings.fold.iris").get("ok"), 30, 0.5)
        a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2)
        a.req("activate alert.dialog 1")
        moved = a.wait("the move", lambda: engine() == "iris", 180, 0.5)
        check("the disk is copied and the machine moves", moved and any("folded" in name for name in os.listdir(folder)), machine_files(os.path.join(lib, "octane2")))
        a.req("alerts off")
    finally:
        a.stop()


def stand_in_runtime():
    """The session's runtime tree with an Instigator that answers check and serves until killed,
    so the install flow runs without discs. Returns the runtime directory to select."""
    real = os.environ["ORIGAMI_RUNTIME_DIR"]
    tree = os.path.join(work, "rt")
    own = os.path.join(tree, "libexec", "origami")
    os.makedirs(own, exist_ok=True)
    for name in os.listdir(real):
        if name != "instigator" and not os.path.lexists(os.path.join(own, name)):
            os.symlink(os.path.join(real, name), os.path.join(own, name))
    share = os.path.join(tree, "share")
    if not os.path.lexists(share):
        os.symlink(os.path.abspath(os.path.join(real, "..", "..", "share")), share)
    script = os.path.join(own, "instigator")
    open(script, "w").write('#!/bin/sh\ncase "$1" in check) cat >/dev/null ;; serve) exec sleep 100000 ;; esac\n')
    os.chmod(script, 0o755)
    return own


def install():
    """The Install IRIX assistant through its own controls, from the release to Finish."""
    create_machine("origin200", "origin200-1")
    a = App({"ORIGAMI_RUNTIME_DIR": stand_in_runtime()})
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open origin200")
        ok = lambda v: a.req(v).get("ok")
        text = lambda w: a.req("activate " + w).get("text")
        widget = lambda w: a.req("widget " + w)
        press = lambda w: a.wait(w, lambda: ok("activate " + w), 30, 0.5)
        at = lambda name: a.wait("step " + name, lambda: text("install.step") == name, 60, 0.5)
        usable = lambda w: a.wait(w, lambda: widget(w).get("sensitive"), 60, 0.5)
        r = a.req("invoke machine.install-irix origin200")
        check("Install IRIX opens", r.get("ok") and at("Release"), r)
        check("6.5.30 Standard is the default", widget("install.release.6.5.30").get("active") and widget("install.profile.standard").get("active"))
        press("install.continue")
        check("Continue moves to discs", at("Discs"))
        empty = os.path.join(work, "discs")
        os.makedirs(empty, exist_ok=True)
        press("install.media.folder")
        a.req("pick " + empty)
        press("install.media.choose")
        verdict = a.wait("the verdict", lambda: (text("install.media.verdict") or "").startswith("That folder"), 30, 0.5)
        check("the folder's verdict is shown", verdict and text("install.media.verdict").endswith(" folder.") and "6.5-base" in text("install.media.verdict"), text("install.media.verdict"))
        check("Continue waits for a complete folder", widget("install.continue").get("sensitive") is False)
        press("install.media.download")
        usable("install.continue")
        press("install.continue")
        at("Software")
        press("install.addon.mipspro")
        press("install.continue")
        check("a serial machine has a Method step, Automatic by default", at("Method") and widget("install.method.auto").get("active"))
        steps = lambda r: [re.sub(r"^\d+\.\s*", "", x) for x in r]
        time.sleep(1)
        shot("install-method")
        au = a.req("audit install.window")
        check("the serial install's step list includes Method and highlights the page shown", "Method" in steps(au["steps"]) and steps(au["current"]) == ["Method"], au)
        press("install.method.guided")
        press("install.continue")
        at("Disk")
        check("a machine with no disk offers to make one", a.wait("size", lambda: widget("install.disk.size").get("found"), 30, 0.5))
        usable("install.continue")
        press("install.continue")
        check("the disk is made and the check step opens", at("Check") and "drives/" in machine_files(os.path.join(lib, "origin200")))
        press("install.check.now")
        passed = a.wait("the check", lambda: text("install.check.status") == "Every disc checked out.", 120, 0.5)
        check("the install media check passes", passed, text("install.check.status"))
        usable("install.continue")
        press("install.continue")
        at("Prepare the disk")
        line = a.wait("the footer", lambda: (text("install.footer") or "").startswith("Install files ready"), 60, 0.5)
        check("the footer says what is ready, with no address", line and text("install.footer") == "Install files ready: IRIX 6.5.30, Standard + MIPSpro 7.4.4 compiler", text("install.footer"))
        time.sleep(1)
        shot("install-guide")
        chrome = a.state()["chrome"]
        check("the guide takes the library's place in the sidebar", chrome["sidebar"] == "guide" and (chrome["guide_header"] or "").startswith("Install IRIX, step 1 of"), [chrome["sidebar"], chrome["guide_header"]])
        check("the set-up dialog is gone", widget("install.window").get("found") is False)
        body = lambda i: widget("install.copy.6.%d.0" % i)
        check("later steps are titles only and the current one is open", body(1).get("mapped") is False and widget("install.type.6.0").get("mapped") is not False, [body(1), widget("install.type.6.0")])
        # Cancel asks first, and Back keeps the server running.
        press("install.cancel")
        asked = a.wait("the question", lambda: ok("activate install.ask stay"), 30, 0.5)
        check("Cancel at Prepare asks and Back keeps the assistant and its server", asked and text("install.step") == "Prepare the disk" and (text("install.footer") or "").startswith("Install files ready"), [text("install.step"), text("install.footer")])
        up = a.wait("up", lambda: (a.machine("origin200") or {}).get("state") in ("Running", "Installing"), 120, 0.5)
        check("the machine starts, and its state reads Installing while the guide runs", up and a.machine("origin200")["state"] == "Installing" and a.state()["chrome"]["title"][1] == "Installing", [a.machine("origin200")["state"], a.state()["chrome"]["title"]])
        received = lambda: (a.machine("origin200")["console_stage"] or {}).get("received", 0)
        a.wait("serial output", lambda: received() > 0, 600, 3)
        check("a serial machine has Type It", widget("install.type.6.0").get("found"))
        time.sleep(1)
        shot("install-guide-running")
        before = received()
        check("Type it sends", ok("activate install.type.6.0"))
        echoed = a.wait("the guest's answer", lambda: received() > before, 60, 1)
        check("the guest answers what Type It sent", echoed, (before, received()))
        # Step 1 is done at the PROM menu, which the guest reaches in its own time.
        serial = os.path.join(lib, "origin200", "logs", "serial.log")
        a.wait("the PROM menu", lambda: b"Option? " in open(serial, "rb").read(), 600, 1)
        seen = a.wait("Seen", lambda: widget("install.seen.6.0").get("mapped") or None, 30, 1)
        time.sleep(1)
        shot("capture-install-seen")
        check("a step the console shows done is marked Seen and folds", bool(seen), widget("install.seen.6.0"))
        press("install.continue")
        press("install.continue")
        at("Install packages")
        press("install.continue")
        at("Finish")
        r = a.req("invoke machine.force-quit origin200")
        down = a.wait("down", lambda: (a.machine("origin200") or {}).get("state") == "Stopped", 60, 0.5)
        check("the machine is stopped", down, [r, a.machine("origin200")])
        # The core may still be finishing the stop, which Finish then reports as busy: press again.
        def finish():
            usable("install.continue")
            ok("activate install.continue")
            return widget("install.step").get("found") is False
        gone = a.wait("the window to close", finish, 60, 2)
        check("Finish closes the window", gone, [text("install.step"), text("install.error"), widget("install.continue")])
        read = lambda: machine_files(os.path.join(lib, "origin200"))
        back = a.wait("the network", lambda: 'mode = "user"' in read(), 20, 0.5)
        check("the network is back as it was", back, read()[-400:])
        # Automatic: Start Over brings the Method step back; Install fails without Inst>.
        a.req("invoke machine.install-irix origin200")
        at("Disk")
        press("install.start-over")
        at("Release")
        for step in ("Discs", "Software", "Method"):
            usable("install.continue")
            press("install.continue")
            at(step)
        check("Start Over offers Automatic again, and the list follows", widget("install.method.auto").get("active") and steps(a.req("audit install.window")["current"]) == ["Method"], a.req("audit install.window"))
        usable("install.continue")
        press("install.continue")
        at("Disk")
        a.wait("erase", lambda: ok("activate install.disk.erase"), 30, 0.5)
        usable("install.continue")
        press("install.continue")
        at("Check")
        press("install.check.now")
        a.wait("the check", lambda: text("install.check.status") == "Every disc checked out.", 120, 0.5)
        usable("install.continue")
        press("install.continue")
        for step in ("Prepare the disk", "Start the installer"):
            at(step)
            usable("install.continue")
            press("install.continue")
        at("Install packages")
        up = a.wait("up again", lambda: (a.machine("origin200") or {}).get("state") in ("Running", "Installing"), 120, 0.5)
        usable("install.apply")
        check("Automatic shows Install and holds Continue", widget("install.apply").get("found") and widget("install.continue").get("sensitive") is False)
        press("install.apply")
        failed = a.wait("the error", lambda: text("install.apply.error"), 180, 2)
        check("a failed automatic install shows the core's sentence and keeps Continue off", failed and widget("install.continue").get("sensitive") is False, [failed, text("install.apply.hint")])
        a.req("invoke machine.force-quit origin200")
        a.wait("down", lambda: (a.machine("origin200") or {}).get("state") == "Stopped", 60, 0.5)
        banner = a.wait("the banner", lambda: widget("install.stopped").get("mapped"), 20, 0.5)
        check("the assistant says the machine stopped and holds Continue", banner and widget("install.continue").get("sensitive") is False, [banner, widget("install.continue")])
        # New Machine offers the install only with an empty disk.
        a.req("invoke machine.new")
        shown = a.wait("the install row", lambda: widget("new.disk.install").get("mapped"), 30, 0.5)
        check("New Machine offers Install IRIX from discs for a machine that runs IRIX", shown, widget("new.disk.install"))
        a.req("activate new.dialog")
    finally:
        a.stop()


def upgrade():
    """A machine made by an older Origami lists as needing an upgrade, shows its card in the
    content (for that machine, whatever else is open), and opens as a machine once upgraded."""
    create_machine("octane2")
    fixtures = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tests", "fixtures", "machines")
    old = os.path.join(lib, "older")
    os.makedirs(old, exist_ok=True)
    shutil.copy(os.path.join(fixtures, "format4-origin200.toml"), os.path.join(old, "machine.toml"))
    a = App()
    try:
        a.wait("library", lambda: "older" in a.state()["library"], 30)
        a.req("alerts on")
        words = lambda: {n: r["word"] for n, r in zip(a.state()["library"], a.state()["chrome"]["row_names"])}
        check("the library says Needs upgrade", words().get("older") == "Needs upgrade", words())
        a.req("open octane2")
        a.req("open older")
        card = a.wait("the card", lambda: (a.state()["chrome"]["card"] or "").endswith("/older") and a.req("widget card.upgrade").get("found"), 10, 0.5)
        chrome = a.state()["chrome"]
        check("opening it shows its own card, not a dialog, over the open machine", card and not a.req("alert").get("found") and not a.machine("older"), [chrome["card"], a.state()["machines"]])
        check("the highlighted row is the machine whose card shows", chrome["selected"] == "older", chrome["selected"])
        check("the title says which machine and its state", chrome["title"] == ["older", "Needs upgrade"], chrome["title"])
        time.sleep(1)
        shot("cards-needs-upgrade")
        a.req("activate card.upgrade")
        opened = a.wait("the machine", lambda: a.machine("older"), 60, 0.5)
        check("the upgraded machine opens", opened, a.state()["chrome"])
        text = open(os.path.join(old, "machine.toml")).read()
        check("its file is the current format", text.startswith("format = 6"), text[:80])
        check("the row no longer says Needs upgrade", words().get("older") != "Needs upgrade", words())
        check("success leaves no dialog or card", not a.req("alert").get("found") and not a.state()["chrome"]["card"], a.state()["chrome"]["card"])
    finally:
        a.stop()


def remove():
    """Remove asks first, with Cancel as the default, then moves a stopped machine's folder to
    the trash (the core's self-test trash here) and says so; the other machines stay."""
    create_machine("octane2")
    create_machine("keepme")
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        a.req("alerts on")
        asked = lambda: a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        a.req("invoke machine.remove octane2")
        al = asked()
        check("Remove asks to move it to the Trash, Cancel first and by default", al.get("heading") == "Move octane2 to the Trash?" and al.get("buttons") == ["Cancel", "Move to Trash"] and al.get("default") == "Cancel", al)
        a.req("activate alert.dialog 0")
        time.sleep(1)
        check("Cancel keeps the machine", os.path.isdir(os.path.join(lib, "octane2")) and "octane2" in a.state()["library"], a.state()["library"])
        a.req("invoke machine.remove octane2")
        asked()
        a.req("activate alert.dialog 1")
        gone = a.wait("the folder to move", lambda: not os.path.exists(os.path.join(lib, "octane2")), 30, 0.5)
        trashed = a.state()["trashed"]
        check("Move to Trash takes the machine's folder out of the library and hands it to the trash", gone and [os.path.basename(t) for t in trashed] == ["octane2"], trashed)
        a.wait("the library", lambda: "octane2" not in a.state()["library"], 30, 0.5)
        check("the library no longer lists it and keeps the other", a.state()["library"] == ["keepme"], a.state()["library"])
        check("a toast says it was moved", a.state()["chrome"]["toast"] == "octane2 moved to the Trash", a.state()["chrome"]["toast"])
        check("a removed machine is gone from the app", not a.machine("octane2"), a.state()["machines"])
    finally:
        a.stop()


def shortcuts():
    """The Keyboard shortcuts command is enabled and opens the shortcuts window."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        check("Keyboard shortcuts is enabled in the menu", a.state()["enabled"]["view.shortcuts"] is True, a.state()["enabled"])
        r = a.req("invoke view.shortcuts")
        opened = a.wait("the window", lambda: a.req("widget shortcuts.window").get("found"), 10, 0.2)
        check("the Keyboard shortcuts window opens", r.get("ok") and opened, r)
    finally:
        a.stop()


def empty():
    """The empty states say the core's words: no machines yet, and nothing chosen."""
    a = App({"ORIGAMI_CUBE_SOFTWARE": "1"})
    try:
        a.wait("the page", lambda: a.req("widget empty.no-machines").get("mapped"), 30, 0.5)
        shot("capture-empty-library")
        # lavapipe is let through above, so the cube is made unless the app logs that it found no GPU.
        log = open(os.path.join(out, "app.log")).read()
        made = "no cube" not in log and "no GPU for the cube" not in log
        cube = a.req("widget empty.no-machines.cube")
        check("an empty library shows the cube where one can be made, else the status page (cube made: %s)" % made, bool(cube.get("mapped")) is made, cube)
        check("an empty library says No machines yet, with a New machine button", a.req("widget empty.no-machines").get("mapped") is True, a.req("widget empty.no-machines"))
    finally:
        a.stop()
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        check("with machines and none open it says Choose a machine", a.wait("the page", lambda: a.req("widget empty.none-selected").get("mapped"), 10, 0.5) is not None, a.req("widget empty.none-selected"))
    finally:
        a.stop()


def forms():
    """New machine, Settings and the shortcuts window as the redesign lays them out, through the real controls."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("invoke machine.new")
        a.wait("the dialog", lambda: a.req("widget new.disk.install").get("found"), 30, 0.5)
        rows = lambda p: {r["name"]: r for r in a.req("rows " + p).get("rows", [])}
        disk = rows("new.disk-row")
        check("the disk choices are rows with the core's captions", disk.get("new.disk-row.install", {}).get("subtitle") == "Start with an empty disk and run the install assistant." and disk.get("new.disk-row.none", {}).get("subtitle") == "Add one later in Settings.", disk)
        check("a ready-made disk, when offered, is first", "new.disk-row.ready" not in disk or list(disk)[0] == "new.disk-row.ready", list(disk))
        time.sleep(3)
        shot("forms-new-machine")
        r = a.req("activate new.name octane2")
        a.req("activate new.disk.none")
        taken = a.wait("Create", lambda: a.req("activate new.create").get("ok"), 20, 0.5)
        a.req("activate new.name")
        shot("forms-new-machine-name")
        a.req("activate new.dialog")
        time.sleep(1)
        a.req("invoke machine.settings octane2")
        a.wait("the dialog", lambda: a.req("widget settings.dialog").get("found"), 30, 0.5)
        a.req("activate prefs.page.network")
        time.sleep(1)
        modes = rows("settings.network-row")
        check("Network modes are rows with radios and the core's captions", set(modes) >= {"settings.network-row.user", "settings.network-row.private", "settings.network-row.none"} and modes["settings.network-row.user"]["subtitle"] == "Internet through this computer.", modes)
        shot("forms-settings-network")
        a.req("activate prefs.page.drives")
        time.sleep(1)
        shot("forms-settings-drives")
        a.req("activate prefs.page.startup-firmware")
        time.sleep(1)
        check("Settings says Startup messages on", a.req("rows settings.startup-messages").get("rows", [{}])[0].get("title") == "Startup messages on", a.req("rows settings.startup-messages"))
        a.req("activate settings.dialog")
        time.sleep(1)
    finally:
        a.stop()


def drops():
    """A CD image dropped on a machine's page changes its disc; a disk image dropped on the library
    starts New machine with it; anything else is refused."""
    create_machine("octane2")
    iso = os.path.join(work, "dropped.iso")
    open(iso, "wb").write(bytes(2048))
    img = os.path.join(work, "dropped.img")
    open(img, "wb").write(bytes(1024 * 1024))
    other = os.path.join(work, "dropped.txt")
    open(other, "w").write("not an image")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        toml = lambda: machine_files(os.path.join(lib, "octane2"))
        r = a.req("drop page " + other)
        check("a file that is no image is refused", r.get("ok") is False, r)
        r = a.req("drop page " + iso)
        check("a CD image dropped on the page is accepted", r.get("ok"), r)
        check("and becomes the machine's CD", a.wait("the file", lambda: "dropped.iso" in toml(), 30, 0.5), toml()[-300:])
        r = a.req("drop library " + img)
        opened = a.wait("New machine", lambda: a.req("widget new.dialog").get("found"), 30, 0.5)
        check("a disk image dropped on the library opens New machine", r.get("ok") and opened, r)
        a.req("activate new.dialog")
    finally:
        a.stop()


def row_state():
    """A library row's dot takes the colour class of the machine's state tone and its tooltip says the
    word, so colour never comes alone. Starting is caution (amber), Running success (green), Stopped none."""
    for n in ("octane2", "octane2-b"):
        create_machine(n)
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        a.req("open octane2")
        a.req("open octane2-b")
        rows = lambda: {r["text"]: r for r in a.state()["chrome"]["row_names"]}
        selected = lambda: a.state()["chrome"]["selected"]
        check("exactly one row is selected, the machine shown", selected() == "octane2-b", selected())
        a.req("select octane2")
        check("and the selection moves with it", a.wait("row", lambda: selected() == "octane2", 10, 0.2) is not None, selected())
        check("a stopped machine's row says its model, with no dot", not rows()["octane2"]["dot"] and rows()["octane2"]["tooltip"].startswith("octane2, Octane2, Stopped"), rows())
        a.req("invoke machine.start octane2")
        a.wait("Starting", lambda: (a.machine("octane2") or {}).get("state") == "Starting", 15, 0.1)
        time.sleep(1)
        # How long Starting lasts depends on the host: judge the dot by the word the row gives.
        def tone():
            r = rows()["octane2"]
            if not r["dot"] or r["word"] not in ("Starting", "Running"):
                return None
            want = "warning" if r["word"] == "Starting" else "success"
            return r["word"] if want in r["dot_classes"] else None
        word = a.wait("the dot", tone, 20, 0.3)
        check("a row's dot takes its state's tone and the row says the word", bool(word), rows()["octane2"])
        shot("row-starting")
        a.req("select octane2-b")
        time.sleep(1)
        check("a machine left for another keeps running", (a.machine("octane2") or {}).get("state") in ("Starting", "Running"), a.machine("octane2"))
        if mode == "x11":
            # Click the stopped row, then step: Ctrl+Shift+Page Down goes to the running machine.
            b = {r["name"]: r["bounds"] for r in a.state()["chrome"]["rows"]}["octane2-b"]
            pointer_to(b[0] + b[2] / 2, b[1] + b[3] / 2)
            time.sleep(0.5)
            click()
            time.sleep(0.5)
            key("ctrl+shift+Next")
            check("Ctrl+Shift+Page Down shows the next running machine", a.wait("step", lambda: a.state()["selection"] == "octane2", 10, 0.2) is not None, a.state()["selection"])
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
    finally:
        a.stop()


def cards():
    """The machine page's cards: a machine that cannot start says why in a sentence with its fix and
    the detail behind Show details."""
    create_machine("broken")
    for name, drive in (("machine.toml", 'type = "disk"\nbus = 0\ntarget = 1\n'), ("host.toml", 'image = "drives/gone.qcow2"\n')):
        open(os.path.join(lib, "broken", name), "a").write('\n[[drive]]\nname = "disk1"\n' + drive)
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open broken")
        a.req("invoke machine.start broken")
        card = a.wait("the card", lambda: a.req("widget card.details").get("found") or None, 30, 0.5)
        rows = a.req("rows machine.page").get("rows", [])
        check("a machine that cannot start shows a card with Show details", bool(card), rows)
        time.sleep(1)
        shot("cards-cant-start")
        check("the title reads what the core says for a start that failed", a.state()["chrome"]["title"] == ["broken", "Stopped unexpectedly"], a.state()["chrome"]["title"])
    finally:
        a.stop()


def captures_misc():
    """Pictures for sign-off that need no running machine: dark mode, the main menu, the shortcuts window, the System
    card on a machine whose disk is recognised, the Can't open row, and New machine with Advanced open and an error."""
    fixture = os.path.abspath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tests", "fixtures", "machines", "disk-irix-6.5.30.img"))
    create_machine("octane2")
    bad = os.path.join(lib, "badbox")
    os.makedirs(bad, exist_ok=True)
    open(os.path.join(bad, "machine.toml"), "w").write("format = 99\n")
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        made, _ = new_machine(a, "sysbox", "Your own image", [fixture])
        a.wait("the OS", lambda: any("IRIX 6.5.30" in (r["tooltip"] or "") for r in a.state()["chrome"]["row_names"]), 60, 0.5)
        words = lambda: {n: r["word"] for n, r in zip(a.state()["library"], a.state()["chrome"]["row_names"])}
        check("an unreadable machine's row says Can't open", words().get("badbox") == "Can't open", words())
        a.req("open sysbox")
        a.wait("the page", lambda: a.machine("sysbox"), 20, 0.5)
        time.sleep(2)
        cards = a.machine("sysbox")["cards"]
        check("a machine whose disk is recognised has a System card beside Memory and Model", len(cards) == 3, cards)
        shot("capture-system-card")
        a.req("open octane2")
        time.sleep(1)
        shot("capture-library-states")
        a.req("scheme dark")
        time.sleep(1.5)
        shot("capture-dark-main")
        a.req("select badbox")
        time.sleep(1)
        shot("capture-dark-cant-open")
        a.req("menu open")
        time.sleep(1)
        shot("capture-dark-main-menu")
        a.req("menu close")
        a.req("scheme light")
        time.sleep(1)
        a.req("menu open")
        time.sleep(1)
        shot("capture-main-menu")
        a.req("menu close")
        time.sleep(0.5)
        r = a.req("invoke view.shortcuts")
        opened = a.wait("the window", lambda: a.req("widget shortcuts.window").get("mapped"), 10, 0.2)
        time.sleep(1)
        shot("capture-shortcuts")
        check("the Keyboard shortcuts window opens", r.get("ok") and opened, r)
        key("Escape")
        time.sleep(1)
        a.req("invoke machine.new")
        a.wait("the dialog", lambda: a.req("widget new.advanced").get("found"), 30, 0.5)
        a.req("activate new.advanced open")
        a.req("activate new.id 0")
        note = a.wait("the error", lambda: (a.req("activate new.id-note").get("text") or "").startswith("Choose a number") or None, 20, 0.5)
        time.sleep(1)
        shot("capture-new-machine-advanced-error")
        check("a bad machine ID is said on its own row, in the core's words", bool(note), a.req("activate new.id-note"))
        a.req("activate new.dialog")
    finally:
        a.stop()


def captures_alerts():
    """Each alert with its default button, Remove with its toast, and the status bar while the mouse is captured."""
    if mode != "x11":
        skip("captures-alerts", "needs XTest")
        return
    for n in ("octane2", "spare"):
        create_machine(n)
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        a.req("alerts on")
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        a.wait("a picture", lambda: (a.machine("octane2") or {}).get("size", [0])[0] > 0, 300, 1)
        time.sleep(3)
        asked = lambda: a.wait("the alert", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
        if mode == "x11":
            # Closing a machine window with its machine up asks; Keep running sends the machine back to the list.
            a.req("invoke window.open-in-new-window octane2")
            a.wait("the machine window", lambda: a.state()["windows"] == 2, 20, 0.3)
            sh("wmctrl", "-c", ":ACTIVE:")
            al = asked()
            time.sleep(0.7)
            shot("capture-alert-close-window")
            check("close-window: the default button is Keep running", al.get("default") == "Keep running", al)
            a.req("activate alert.dialog %d" % al["buttons"].index("Keep running"))
            a.wait("the window to close", lambda: a.state()["windows"] == 1, 20, 0.3)
            check("close-window: the machine is still running, in the list", (a.machine("octane2") or {}).get("state") == "Running", a.machine("octane2"))
            a.req("select octane2")
        for command, name, want in (
            ("machine.stop", "power-off", "Cancel"),
            ("machine.reset", "reset", "Cancel"),
            ("machine.force-quit", "force-quit", "Cancel"),
                        ("app.quit", "quit", "Keep running"),
        ):
            a.req("invoke %s octane2" % command)
            al = asked()
            time.sleep(0.7)
            shot("capture-alert-" + name)
            check("%s: the default button is %s" % (name, want), al.get("default") == want, al)
            a.req("activate alert.dialog %d" % al["buttons"].index("Cancel"))
            a.wait("the alert to go", lambda: not a.req("alert").get("found"), 10, 0.2)
        # The status bar while the mouse is captured.
        screen_up(a, "octane2")
        a.req("invoke machine.pointer-capture octane2")
        c = screen_centre(a, "octane2")
        pointer_to(*c)
        time.sleep(0.5)
        click()
        got = a.wait("capture", lambda: a.machine("octane2")["captured"], 10, 0.2)
        a.wait("the words", lambda: "Captured" in a.state()["chrome"]["bottom_bar"]["pointer"], 5, 0.2)
        time.sleep(1)
        shot("capture-status-bar-captured")
        check("the status bar says how to release the captured mouse", "Captured, press Ctrl+Alt to release" == a.state()["chrome"]["bottom_bar"]["pointer"], a.state()["chrome"]["bottom_bar"])
        key("ctrl+alt")
        a.req("invoke machine.capture-mouse octane2")
        a.req("alerts off")
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
        a.req("alerts on")
        a.req("invoke machine.remove spare")
        al = asked()
        time.sleep(0.7)
        shot("capture-alert-remove")
        check("remove: the default button is Cancel", al.get("default") == "Cancel", al)
        a.req("activate alert.dialog 1")
        a.wait("the machine to go", lambda: "spare" not in a.state()["library"], 30, 0.5)
        time.sleep(0.7)
        shot("capture-remove-toast")
        check("a toast says it moved to the Trash", a.state()["chrome"]["toast"] == "spare moved to the Trash", a.state()["chrome"]["toast"])
    finally:
        a.stop()


def captures_saving():
    """The Saving card while a machine takes its time to stop: the emulator is held still, so the clean stop waits."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        time.sleep(15)
        qemu_signal("octane2", signal.SIGSTOP)
        a.req("invoke machine.stop octane2")
        saw = a.wait("Saving", lambda: (a.machine("octane2") or {}).get("state") == "Saving" or None, 30, 0.2)
        time.sleep(1)
        shot("capture-card-saving")
        check("a machine on its way down reads Saving with its card", bool(saw), a.machine("octane2")["state"])
        qemu_signal("octane2", signal.SIGCONT)
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
    finally:
        try:
            qemu_signal("octane2", signal.SIGCONT)
        except (OSError, ValueError, KeyError):
            pass
        a.stop()


def captures_leftrunning():
    """The Left running card: the app quits, the machine keeps going, and the next app finds it."""
    create_machine("octane2")
    a = App()
    a.wait("library", lambda: a.state()["library"], 30)
    a.req("open octane2")
    a.req("invoke machine.start octane2")
    a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
    time.sleep(5)
    # The app goes without stopping the machine; the machine's own runner stays up.
    a.proc.kill()
    a.proc.wait()
    b = App()
    try:
        b.wait("library", lambda: b.state()["library"], 30)
        b.req("open octane2")
        saw = b.wait("Left running", lambda: (b.machine("octane2") or {}).get("state") == "Left running" or None, 30, 0.5)
        time.sleep(1)
        shot("capture-card-left-running")
        check("a machine that kept running after the app quit reads Left running", bool(saw), b.machine("octane2") and b.machine("octane2")["state"])
        b.req("invoke machine.start octane2")
        b.wait("attached", lambda: (b.machine("octane2") or {}).get("state") == "Running" or None, 60, 0.5)
        b.req("invoke machine.force-quit octane2")
        b.wait("down", lambda: (b.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
    finally:
        b.stop()


def restore():
    """The selection and the windows of running machines come back at launch, and nothing starts."""
    if mode != "x11":
        skip("restore", "needs a window manager")
        return
    create_machine("octane2")
    create_machine("octane2-b")
    a = App()
    a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
    a.req("open octane2")
    a.req("invoke window.open-in-new-window octane2")
    a.wait("the machine window", lambda: a.state()["windows"] == 2, 20, 0.3)
    a.req("invoke machine.start octane2")
    a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
    a.req("open octane2-b")
    time.sleep(2)
    # A normal quit with Keep running: the windows close with the app, and the machine's runner stays up.
    a.req("invoke app.quit")
    al = a.wait("the quit question", lambda: a.req("alert") if a.req("alert").get("found") else None, 10, 0.2) or {}
    check("quitting with a machine running asks, with Keep running first", (al.get("buttons") or [None])[0] == "Keep running", al)
    a.req("activate alert.dialog %d" % al["buttons"].index("Keep running"))
    try:
        a.proc.wait(timeout=60)
    except subprocess.TimeoutExpired:
        a.proc.kill()
        a.proc.wait()
        check("the app quits when the answer is Keep running", False, "still running after 60 s")
    b = App()
    try:
        b.wait("library", lambda: len(b.state()["library"]) == 2, 30)
        got = b.wait("the windows", lambda: b.state()["windows"] == 2 or None, 30, 0.3)
        check("the machine left running gets its window back", bool(got) and [w["machine"] for w in b.state()["machine_windows"]] == ["octane2"], [b.state()["windows"], b.state()["machine_windows"]])
        check("the library window shows the selection it had", b.state()["selection"] == "octane2-b" and b.state()["chrome"]["selected"] == "octane2-b", [b.state()["selection"], b.state()["chrome"]["selected"]])
        check("nothing was started", (b.machine("octane2-b") or {}).get("state") == "Stopped", b.machine("octane2-b"))
        b.req("invoke machine.force-quit octane2")
        b.wait("down", lambda: (b.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
    finally:
        b.stop()


def stopped():
    """A machine that ends by itself while another is shown says so in a toast, once, with a way to it."""
    create_machine("octane2")
    create_machine("octane2-b")
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        a.req("open octane2-b")
        qemu_signal("octane2", signal.SIGKILL)
        toast = a.wait("the toast", lambda: a.state()["chrome"]["toast"] == "octane2 stopped unexpectedly" or None, 60, 0.5)
        check("a machine out of view that stops by itself raises a toast", bool(toast), a.state()["chrome"]["toast"])
        check("and the row says so", a.wait("row", lambda: {r["text"]: r["word"] for r in a.state()["chrome"]["row_names"]}.get("octane2") == "Stopped unexpectedly" or None, 20, 0.3) is not None, a.state()["chrome"]["row_names"])
        check("the selection stays where it was", a.state()["selection"] == "octane2-b", a.state()["selection"])
    finally:
        a.stop()


def library_close():
    """Closing the library window quits, whatever machine windows are open, and asks nothing when no machine runs."""
    if mode != "x11":
        skip("library close", "needs a window manager to close a window")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke window.open-in-new-window octane2")
        a.wait("the machine window", lambda: a.state()["windows"] == 2, 20, 0.3)
        title = a.state()["chrome"]["window_title"]
        sh("wmctrl", "-F", "-c", title)
        try:
            a.proc.wait(timeout=30)
            check("closing the library window quits with a stopped machine's window open", True)
        except subprocess.TimeoutExpired:
            check("closing the library window quits with a stopped machine's window open", False, [title, sh("wmctrl", "-l").stdout])
    finally:
        if a.proc.poll() is None:
            a.stop()


def keys():
    """Arrows and clicks on a row never give the keyboard to a running machine; Return does."""
    if mode != "x11":
        skip("keys", "needs XTest")
        return
    create_machine("octane2")
    create_machine("octane2-b")
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 2, 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        a.req("open octane2-b")
        a.wait("laid out", lambda: all(r["bounds"][2] > 50 for r in a.state()["chrome"]["rows"]), 10, 0.2)
        b = {r["name"]: r["bounds"] for r in a.state()["chrome"]["rows"]}["octane2"]
        pointer_to(b[0] + b[2] / 2, b[1] + b[3] / 2)
        time.sleep(0.5)
        click()
        a.wait("shown", lambda: a.state()["selection"] == "octane2", 10, 0.2)
        time.sleep(1)
        check("a click on a running machine's row leaves the keyboard out of it", a.machine("octane2")["visible"] and not a.machine("octane2")["keyboard"], a.machine("octane2"))
        key("Down")
        key("Up")
        a.wait("back", lambda: a.state()["selection"] == "octane2", 10, 0.2)
        time.sleep(1)
        check("so do the arrow keys", not a.machine("octane2")["keyboard"], a.machine("octane2"))
        key("Return")
        got = a.wait("the keyboard", lambda: a.machine("octane2")["keyboard"] or None, 10, 0.2)
        check("Return on the row gives the machine the keyboard", bool(got), a.machine("octane2"))
        a.req("invoke machine.force-quit octane2")
        a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
    finally:
        a.stop()


def library_folder():
    """Choosing another library folder re-lists at once, with no restart."""
    create_machine("octane2")
    other = os.path.join(work, "other-library")
    create_machine_in(other, "indy")
    a = App()
    try:
        a.wait("library", lambda: "octane2" in a.state()["library"], 30)
        a.req("library " + other)
        r = a.wait("switched", lambda: "indy" in a.state()["library"] and "octane2" not in a.state()["library"], 10, 0.1)
        check("the library shows the new folder's machines", r is not None, a.state()["library"])
        a.req("library " + lib)
        r = a.wait("back", lambda: "octane2" in a.state()["library"] and "indy" not in a.state()["library"], 10, 0.1)
        check("and the old folder's again", r is not None, a.state()["library"])
    finally:
        a.stop()


def popout():
    """A machine opened in a window of its own, and that window closed: the machine
    goes back to the list with nothing orphaned, and opens again."""
    if mode != "x11":
        skip("machine window", "needs a window manager to close a window")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        check("one window to start with", a.state()["windows"] == 1)
        a.req("invoke window.open-in-new-window octane2")
        time.sleep(1.5)
        check("the machine is in a window of its own", a.state()["windows"] == 2 and a.machine("octane2")["visible"], a.state()["windows"])
        check("and the library has nothing selected", a.state()["selection"] is None, a.state()["selection"])
        shot("machine-window")
        a.req("invoke window.open-in-new-window octane2")
        time.sleep(0.5)
        check("asking again raises that window and makes no second", a.state()["windows"] == 2, a.state()["windows"])
        sh("wmctrl", "-c", ":ACTIVE:")
        gone = a.wait("machine window closed", lambda: a.state()["windows"] == 1, 10, 0.3)
        check("closing a stopped machine's window asks nothing and closes it", gone is not None, [a.state()["windows"], sh("wmctrl", "-l").stdout])
        check("the machine stays in the list, unselected", a.machine("octane2") is not None and a.state()["selection"] is None and a.machine("octane2")["window"] is None, a.state()["machines"])
        a.req("open octane2")
        time.sleep(1)
        m = a.machine("octane2")
        check("selecting it shows it in the library window", m is not None and m["visible"], m)
        # Cycle it out and in: no error, nothing left behind.
        for _ in range(5):
            a.req("invoke window.open-in-new-window octane2")
            time.sleep(0.6)
            sh("wmctrl", "-c", ":ACTIVE:")
            time.sleep(0.6)
            a.req("open octane2")
            time.sleep(0.4)
        check("five more window and close cycles leave one window and one machine", a.state()["windows"] == 1 and len(a.state()["machines"]) == 1, a.state()["windows"])
    finally:
        a.stop()


def hidpi():
    """Two machines of one product are told apart by real clicks on the
    library, and the guest picture sits at the right scale for the display
    (GDK_SCALE, or the compositor's scale), with the pointer mapped through it."""
    factor = float(os.environ.get("GDK_SCALE") or 1)
    create_machine("octane2")
    create_machine("octane2b")
    start_vptr()
    a = App()
    try:
        s = a.wait("library", lambda: len(a.state()["library_rows"]) == 2 and a.state(), 30)
        check("both machines are listed", bool(s), s and s["library"])
        if s and mode == "x11":
            # The rows are listed before the sidebar is laid out; their bounds read
            # as a 16x0 box at x=-8 until then, and a click there misses.
            a.wait("laid out", lambda: all(r["bounds"][2] > 50 and r["bounds"][3] > 10 for r in a.state()["library_rows"]), 10, 0.1)
            rows = {os.path.basename(r["dir"]): r["bounds"] for r in a.state()["library_rows"]}
            for name, shown in [("octane2b", ["octane2b"]), ("octane2", ["octane2", "octane2b"]), ("octane2b", ["octane2", "octane2b"])]:
                b = rows[name]
                pointer_to((b[0] + b[2] / 2) * factor, (b[1] + b[3] / 2) * factor)
                click()
                a.wait("%s selected" % name, lambda: a.state()["selection"] == name, 10, 0.2)
                s = a.state()
                got = sorted(m["name"] for m in s["machines"])
                check("clicking the %s row shows %s, once" % (name, name), got == shown and s["selection"] == name, [got, s["selection"], b])
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        c = prom_ready(a, "octane2")
        check("first picture within 15 min", c is not None)
        if not c:
            return
        if mode == "x11":
            # Closing it needs wmctrl, and under sway it would stay over the picture.
            r = a.req("invoke window.console octane2")
            check("the Console in new window command opens the console", r.get("ok"), r)
            time.sleep(1)
            shot("console")
            sh("wmctrl", "-c", ":ACTIVE:")
            time.sleep(0.5)
        win = app_window()
        time.sleep(1.5)
        first = a.machine("octane2")["picture"]
        fac = a.machine("octane2")["scale_factor"]
        if first and win:
            mon = [int(v) for v in (os.environ.get("XVFB_SCREEN") or "1600x1300").split("x")]
            ww = [int(v.split("=")[1]) for v in sh("xdotool", "getwindowgeometry", "--shell", win).stdout.split() if v[:6] in ("WIDTH=", "HEIGHT")]
            # 1 logical px per guest px if it fits, else the window nearly fills the monitor on one axis.
            one = abs(first["step"] - fac) < 1e-6
            fills_mon = ww[0] >= mon[0] / fac - 32 - 16 or ww[1] >= mon[1] / fac - 96 - 16
            check("first appearance is 1 logical px per guest px, or the largest that fits (step %.3f)" % first["step"], first["step"] <= fac + 1e-6 and (one or fills_mon), [first, ww, mon])

        def win_size():
            r = sh("xdotool", "getwindowgeometry", "--shell", win)
            g = dict(l.split("=") for l in r.stdout.split() if "=" in l)
            return (int(g["WIDTH"]), int(g["HEIGHT"]))

        def fills(pic, view_w, view_h, factor):
            # One axis is the whole view, to a device pixel; the other is no larger.
            dw, dh = pic["device"][2], pic["device"][3]
            return (abs(dw - view_w * factor) <= factor and dh <= view_h * factor + 1) or (abs(dh - view_h * factor) <= factor and dw <= view_w * factor + 1)

        if win:
            # run.sh passes an unset HIDPI_WINDOW through as empty.
            size = (os.environ.get("HIDPI_WINDOW") or "1500 1200").split()
            sh("xdotool", "windowsize", win, size[0], size[1])
            time.sleep(1.5)
        a.req("invoke view.fit octane2")
        time.sleep(1)
        m = a.machine("octane2")
        pic = m["picture"]
        env_factor = os.environ.get("GDK_SCALE")
        if env_factor:
            check("scale factor is seen", abs(m["scale_factor"] - float(env_factor)) < 0.01, m["scale_factor"])
        factor = m["scale_factor"]
        view_w, view_h = m["screen_bounds"][2], m["screen_bounds"][3]
        guest = m["size"]
        want = min(view_w * factor / guest[0], view_h * factor / guest[1])
        check("fit fills the view at step %.3f" % want, abs(pic["step"] - want) < 0.002 and fills(pic, view_w, view_h, factor), [pic, want])
        check("a fractional step is not drawn nearest", pic["nearest"] == (abs(pic["step"] - round(pic["step"])) < 1e-6 and pic["step"] >= 1), pic)
        shot("hidpi-fit")
        if mode != "x11" and pic["nearest"]:
            bad = device_pixels_differing(a, "hidpi-fit-device")
            check("fit at step %s: every guest pixel is whole device pixels, unsmoothed (%s differ)" % (pic["step"], bad), bad == 0, bad)
        elif mode != "x11":
            off = device_pixels_resampled(a, "hidpi-fit-device")
            check("fit: the picture is the guest resized once, at device resolution (%.2f%% of pixels differ, at most 5)" % (100 * off), off < 0.05, off)
        json.dump(a.machine("octane2"), open(os.path.join(out, "geometry.json"), "w"))
        if win:
            before = win_size()
            a.req("invoke view.fit octane2")
            time.sleep(0.8)
            check("Fit to Window does not resize the window", win_size() == before, [before, win_size()])
            sh("xdotool", "windowsize", win, "1100", "900")
            time.sleep(1.2)
            sized = win_size()
            time.sleep(1)
            m = a.machine("octane2")
            check("a window resize by the user is filled and not undone", win_size() == sized and fills(m["picture"], m["screen_bounds"][2], m["screen_bounds"][3], factor), [sized, win_size(), m["picture"]])
        for cmd, step in [("view.scale-1x", factor), ("view.actual-size", 1.0)]:
            a.req("invoke %s octane2" % cmd)
            time.sleep(1.2)
            # The window follows the request when the window system lets it, which a loaded machine delays: look for up to 6 s.
            a.wait("the picture to reach step %s" % step, lambda: abs(a.machine("octane2")["picture"]["step"] - step) < 1e-6, 6, 0.3)
            m = a.machine("octane2")
            pic = m["picture"]
            # The monitor's logical size, less the app's margin and room for the sidebar and bars.
            mon = [int(v) / factor for v in (os.environ.get("XVFB_SCREEN") or "1600x1300").split("x")]
            if guest[0] * step / factor <= mon[0] - 32 - 300 and guest[1] * step / factor <= mon[1] - 96 - 100:
                check("%s: %s device px per guest px" % (cmd, step), abs(pic["step"] - step) < 1e-6, pic)
            elif not win:
                check("%s: a fullscreen window is not resized, so the picture keeps filling it" % cmd, fills(pic, m["screen_bounds"][2], m["screen_bounds"][3], factor), [pic, m["screen_bounds"]])
            else:
                check("%s: does not fit the monitor, so the picture fills what the window can be" % cmd, pic["step"] <= step + 1e-6 and win_size()[0] <= mon[0] * factor, [pic, mon])
            shot("hidpi-" + cmd.split(".")[1])
            bad = device_pixels_differing(a, "hidpi-%s-device" % cmd.split(".")[1]) if mode == "x11" else None
            if bad is None:
                skip("%s: device pixels" % cmd, "needs X11 to resize the window" if mode != "x11" else "step %s is not whole" % pic["step"])
            else:
                check("%s: every guest pixel is %d x %d device pixels, unsmoothed (%d differ)" % (cmd, round(pic["step"]), round(pic["step"]), bad), bad == 0, bad)
            if win:
                held = win_size()
                time.sleep(1)
                check("%s: the window stays where it was put" % cmd, win_size() == held, [held, win_size()])
            if mode == "x11":
                # Follow: the host pointer a quarter and three quarters across the
                # picture lands on the same fraction of the guest's screen.
                bx, by = m["screen_bounds"][0], m["screen_bounds"][1]
                r = pic["rect"]
                seen = []
                for fx, fy in [(0.25, 0.25), (0.75, 0.6)]:
                    pointer_to((bx + r[0] + fx * r[2]) * factor, (by + r[1] + fy * r[3]) * factor)
                    time.sleep(0.4)
                    pointer_to((bx + r[0] + fx * r[2]) * factor + 1, (by + r[1] + fy * r[3]) * factor)
                    time.sleep(0.6)
                    seen.append(a.machine("octane2")["pointer_at"])
                # The window frame offsets both points alike, so compare the distance
                # between them: half the guest's width and 35% of its height.
                d = (seen[1][0] - seen[0][0], seen[1][1] - seen[0][1])
                check("%s: moving across half the picture moves the guest pointer half its screen" % cmd,
                      abs(d[0] - 0.5 * guest[0]) <= 3 and abs(d[1] - 0.35 * guest[1]) <= 3, [d, seen])
        a.req("invoke view.fit octane2")
        time.sleep(1)
        st = a.req("stats")
        json.dump(st, open(os.path.join(out, "stats.json"), "w"), indent=1)
        print(json.dumps(st["machines"][0].get("pump_us")), json.dumps(st["machines"][0].get("gpu_copy_us")))
    finally:
        a.stop()


def pointer_over_pixel(a, name="octane2"):
    """A pointer three quarters into device pixel (101, 301) of the drawn picture is over guest pixel 101, 301."""
    if VPTR is None:
        skip("pointer maps to the drawn pixel", "no virtual pointer helper")
        return
    ox, oy = picture_origin(a.machine(name))
    w, h = (int(v) for v in re.search(r"resolution (\d+)x(\d+)", os.environ["SWAY_OUTPUT"]).groups())
    for _ in range(2):
        vp("abs %d %d %d %d" % (4 * (ox + 101) + 3, 4 * (oy + 301) + 3, 4 * w, 4 * h))
    got = a.wait("the pointer's pixel", lambda: a.machine(name)["pointer_at"] == [101, 301], 5, 0.2)
    check("the pointer maps to the guest pixel drawn under it", got is not None, a.machine(name)["pointer_at"])


def sharp():
    """View > Actual Size at a fractional scale (fullscreen sway, SWAY_FULLSCREEN=1): the view is a device
    pixel or so over the picture, which must still be one device pixel per guest pixel, unsmoothed."""
    start_vptr()
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        check("first picture within 15 min", prom_ready(a, "octane2") is not None)
        a.req("invoke view.actual-size octane2")
        a.wait("one device pixel per guest pixel", lambda: abs(a.machine("octane2")["picture"]["step"] - 1.0) < 1e-6, 15, 0.5)
        time.sleep(1.5)
        m = a.machine("octane2")
        check("actual size at scale %s is 1 device pixel per guest pixel" % m["scale_factor"], m["picture"]["step"] == 1.0 and m["picture"]["nearest"], m["picture"])
        shot("actual-size")
        bad = device_pixels_differing(a, "actual-size-device")
        check("every guest pixel is one device pixel, unsmoothed (%s differ)" % bad, bad == 0, bad)
        pointer_over_pixel(a)
    finally:
        a.stop()


def actual_size_loop():
    """The View menu's sizes, repeated on one running machine: from a window the user made small or large,
    Scale 1x then Actual Size must give 1 logical and 1 device pixel per guest pixel each time.
    LOOPS (default 30) rounds; the picture's step is read a second after each command."""
    loops = int(os.environ.get("LOOPS") or 30)
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        check("first picture within 15 min", prom_ready(a, "octane2") is not None)
        win = app_window()
        if not win:
            skip("actual-size loop", "no window to drive (needs X11)")
            return
        factor = a.machine("octane2")["scale_factor"]
        guest = a.machine("octane2")["size"]
        sizes = [tuple(int(v) for v in t.split("x")) for t in (os.environ.get("SIZES") or "1100x900,1500x1200,900x700,1300x1000").split(",")]
        bad = 0
        for i in range(loops):
            w, h = sizes[i % len(sizes)]
            sh("xdotool", "windowsize", win, str(round(w * factor)), str(round(h * factor)))
            time.sleep(1.2)
            for cmd, step in [("view.scale-1x", factor), ("view.actual-size", 1.0)]:
                a.req("invoke %s octane2" % cmd)
                time.sleep(1.2)
                pic = a.machine("octane2")["picture"]
                ok = abs(pic["step"] - step) < 1e-6
                if not ok:
                    bad += 1
                check("round %d (%dx%d first) %s: %s device px per guest px" % (i, w, h, cmd, step), ok, pic)
        check("no round ended short", bad == 0, bad)
    finally:
        a.stop()


def late_resize():
    """A window manager that applies a requested size seconds late (a loaded host) must not leave the
    picture short: Actual Size asked while openbox is stopped, then openbox resumed 8 s later."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        check("first picture within 15 min", prom_ready(a, "octane2") is not None)
        win = app_window()
        wm = sh("pgrep", "-x", "openbox").stdout.split()
        if not win or not wm:
            skip("late resize", "needs X11 and openbox")
            return
        factor = a.machine("octane2")["scale_factor"]
        sh("xdotool", "windowsize", win, str(round(900 * factor)), str(round(700 * factor)))
        time.sleep(2)
        for pid in wm:
            os.kill(int(pid), signal.SIGSTOP)
        try:
            a.req("invoke view.actual-size octane2")
            time.sleep(8)
        finally:
            for pid in wm:
                try:
                    os.kill(int(pid), signal.SIGCONT)
                except ProcessLookupError:
                    pass
        pic = a.wait("Actual Size to land", lambda: (lambda p: p if abs(p["step"] - 1.0) < 1e-6 else None)(a.machine("octane2")["picture"]), 20, 1)
        check("Actual Size reached after the window manager resumed: 1 device px per guest px", pic, a.machine("octane2")["picture"])
    finally:
        a.stop()


def behaviour():
    """The core's behaviour table (the `behaviour` request), row by row, on the real window with
    a running machine: the picture rectangle and window frame read back after real commands, resizes
    and window-manager actions, against the table's literal device-pixel numbers. Runs at the
    display's scale (GDK_SCALE) and takes the rows for it."""
    factor = float(os.environ.get("GDK_SCALE") or 1)
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        check("first picture within 15 min", prom_ready(a, "octane2") is not None)
        win = app_window()
        if not win:
            skip("behaviour table", "no window to drive (needs X11)")
            return
        table = a.req("behaviour")
        guest = table["guest"]
        mon = [int(v) / factor for v in (os.environ.get("XVFB_SCREEN") or "1600x1300").split("x")[:2]]
        menu = {"view-fit": "view.fit", "view-actual": "view.actual-size", "view1x": "view.scale-1x", "view2x": "view.scale-2x"}
        hexid = "0x%x" % int(win)

        def win_size():
            g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", win).stdout.split() if "=" in l)
            return (int(g["WIDTH"]), int(g["HEIGHT"]))

        def seen():
            m = a.machine("octane2")
            if not m or not m.get("picture") or not m.get("screen_bounds"):
                return None
            f = m["scale_factor"]
            b = m["screen_bounds"]
            return {"frame": win_size(), "pane": (b[2], b[3]), "pane_dev": (round(b[2] * f), round(b[3] * f)), "pic": m["picture"]["device"], "step": m["picture"]["step"], "factor": f}

        def settle():
            last, stable, end = None, 0, time.time() + 10
            while time.time() < end:
                time.sleep(0.25)
                s = seen()
                if not s:
                    continue
                stable = stable + 1 if last and (s["frame"], s["pic"]) == (last["frame"], last["pic"]) else 0
                last = s
                if stable >= 4:
                    return s
            return last

        def set_pane(pw, ph):
            for _ in range(6):
                s = settle()
                if not s:
                    return False
                dw, dh = pw - s["pane"][0], ph - s["pane"][1]
                if abs(dw) < 0.5 and abs(dh) < 0.5:
                    return True
                sh("xdotool", "windowsize", win, str(round(s["frame"][0] + dw * factor)), str(round(s["frame"][1] + dh * factor)))
            s = settle()
            return bool(s) and abs(pw - s["pane"][0]) <= 1 and abs(ph - s["pane"][1]) <= 1

        def evaluate(req):
            # One JSON request for the core's checker; no spaces, as the automation line splits on them.
            return a.req("behaviour-evaluate " + json.dumps(req, separators=(",", ":")))

        ran, skipped = 0, []
        for row in table["rows"]:
            rid = row["id"]
            s0 = settle()
            if not s0:
                check("behaviour: " + rid, False, "no picture")
                continue
            # The monitor's logical size, less the app's margin and the window's chrome.
            chrome = (s0["frame"][0] / factor - s0["pane"][0], s0["frame"][1] / factor - s0["pane"][1])
            room = [round(mon[0] - 32 - chrome[0]), round(mon[1] - 96 - chrome[1])]
            ask = {"op": "skip", "id": rid, "scale": factor, "room_available": room, "pane_reached": True}
            why = evaluate(ask)["skip"]
            if why:
                skipped.append("%s: %s" % (rid, why))
                continue
            if row["view_before"]:
                a.req("invoke %s octane2" % menu[row["view_before"]])
            # An action that shrinks the window may be refused by its minimum size: try that pane first.
            small = row["room"] and row["pane"] and (row["room"][0] < row["pane"][0] or row["room"][1] < row["pane"][1])
            if small and not set_pane(*row["room"]):
                skipped.append("%s: %s" % (rid, evaluate(dict(ask, pane_reached=False))["skip"]))
                continue
            if row["pane"] and not set_pane(*row["pane"]):
                skipped.append("%s: %s" % (rid, evaluate(dict(ask, pane_reached=False))["skip"]))
                continue
            was = settle()
            act = row["action"]
            if act in menu:
                a.req("invoke %s octane2" % menu[act])
            elif act == "zoom":
                sh("wmctrl", "-i", "-r", hexid, "-b", "add,maximized_vert,maximized_horz")
            elif act == "reattach":
                # Close the new window by id: the active one is not yet the new one on a loaded host.
                windows = lambda: set(window_ids("Origami"))
                before = windows()
                a.req("invoke window.open-in-new-window octane2")
                added = a.wait("the new window", lambda: windows() - before, 60, 0.5)
                sh("wmctrl", "-i", "-c", "0x%x" % int(next(iter(added or [0]))))
                a.wait("the new window to close", lambda: a.state()["windows"] == 1 and windows() == before, 60, 0.5)
                a.req("open octane2")
            elif act == "first-window":
                # A PROM does not answer a clean power-off, so end the run the way Force Quit does.
                a.req("invoke machine.force-quit octane2")
                a.wait("stopped", lambda: (a.machine("octane2") or {}).get("state") in ("Stopped", "Stopped unexpectedly"), 60)
                time.sleep(1)
                # A start asked for while the stop is still settling is dropped, and the machine then stays stopped: ask again.
                for _ in range(3):
                    a.req("invoke machine.start octane2")
                    if a.wait("started", lambda: (a.machine("octane2") or {}).get("state") != "Stopped", 20, 1):
                        break
                if not prom_ready(a, "octane2"):
                    check("behaviour: " + rid, False, "no picture after the restart")
                    continue
            elif act != "resize":
                check("behaviour: " + rid, False, "unknown action " + act)
                continue
            if not was:
                check("behaviour: " + rid, False, [was, None, a.state()["windows"]])
                continue

            def judge():
                # A loaded host applies the command late: look again, never resend it, or a dropped one is hidden.
                now = settle()
                if not now:
                    return None
                time.sleep(1)
                later = seen()
                # GTK lays the picture out from the widget on every allocation: there is no separate draw to force or to miss.
                problems = evaluate({
                    "op": "check", "id": rid, "scale": factor, "pane_dev": list(now["pane_dev"]),
                    "picture_before": was["pic"], "picture": now["pic"],
                    "surface": now["pic"][2:], "rendered": [0, 0, now["pic"][2], now["pic"][3]],
                    "frame_before": list(was["frame"]), "frame": list(now["frame"]),
                    "later": {"frame": list(later["frame"]), "picture": later["pic"]} if later else None,
                    "drew": None,
                })["problems"]
                verdict.update(now=now, problems=problems)
                return not problems

            verdict = {}
            began = time.time()
            a.wait("the window to reach what " + rid + " expects", judge, 60, 0)
            took = round(time.time() - began, 1)
            now = verdict.get("now")
            if not now:
                m = a.machine("octane2") or {}
                check("behaviour: " + rid, False, [was, now, {k: v for k, v in m.items() if k not in ("cards", "cpu_panel", "diagnostics", "console", "console_stage")}, a.state()["windows"]])
                continue
            ran += 1
            problems = verdict["problems"]
            print("behaviour: %s settled after %ss" % (rid, took), flush=True)
            check("behaviour: " + rid, not problems, {"problems": problems, "picture": now["pic"], "pane": now["pane_dev"], "frame": now["frame"], "scale": factor})
            if act == "zoom":
                sh("wmctrl", "-i", "-r", hexid, "-b", "remove,maximized_vert,maximized_horz")
                time.sleep(0.5)
        check("behaviour: enough rows ran", ran >= 6, {"ran": ran, "skipped": skipped})
        for sk in skipped:
            skip("behaviour: " + sk.split(":")[0], sk.split(": ", 1)[1])
        shot("behaviour-end")
    finally:
        a.stop()


def frames():
    """Boot to the PROM and record what presenting cost, for comparing builds."""
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        c = prom_ready(a, "octane2")
        check("first picture within 15 min", c is not None)
        time.sleep(5)
        st = a.req("stats")
        json.dump(st, open(os.path.join(out, "stats.json"), "w"), indent=1)
        m = st["machines"][0]
        print("frames", m["frames_imported"], "rows_copied", m["rows_copied_fallback"], "pump_us", m["pump_us"], "gpu_copy_us", m["gpu_copy_us"], "cpu_s", st["cpu_s"])
        shot("frames")
    finally:
        a.stop()


def sidebar():
    """The library's rows under real clicks and keys: one click selects and shows the machine, an arrow
    does the same, Ctrl+Shift+digit picks a row, the row menu offers its items, and Open in new window
    gives a machine a window of its own and leaves a page behind."""
    if mode != "x11":
        skip("sidebar", "needs XTest")
        return
    long_name = "a-long-machine-name-that-cannot-fit-in-a-sidebar-row"
    for n in ("octane2", "octane2-b", "octane2-c", long_name):
        create_machine(n)
    a = App()
    try:
        a.wait("library", lambda: len(a.state()["library"]) == 4, 30)
        chrome = lambda: a.state()["chrome"]
        opened = lambda: sorted(m["name"] for m in a.state()["machines"])

        def row(name):
            # Past the double-click time, so one sequence's clicks never join
            # the last one's, and after the pointer has settled on the row.
            time.sleep(0.7)
            b = {r["name"]: r["bounds"] for r in chrome()["rows"]}[name]
            # The library window by its title: a machine window may be open as well.
            title = chrome()["window_title"]
            lib = window_ids("^" + re.escape(title) + "$")
            if lib:
                sh("wmctrl", "-i", "-a", lib[-1])
                time.sleep(0.5)
            pointer_to(b[0] + b[2] / 2, b[1] + b[3] / 2, lib[-1] if lib else None)
            time.sleep(0.3)

        time.sleep(1)
        shot("sidebar-empty")
        check("nothing is selected at the start", chrome()["selected"] is None and a.state()["selection"] is None, [chrome()["selected"], a.state()["selection"]])
        check("rows carry no pill", chrome()["row_pills"] == 0, chrome()["row_pills"])
        long = [r for r in chrome()["row_names"] if r["text"] == long_name]
        check("a long name is middle-ellipsized", bool(long) and long[0]["mode"] == "middle" and long[0]["ellipsized"], long)
        check("a stopped row says its model, with no dot", all(r["word"] == "Octane2" and not r["dot"] for r in chrome()["row_names"] if r["text"].startswith("octane2")), chrome()["row_names"])
        names = [r["name"] for r in chrome()["rows"]]
        check("the rows are in the core's order", names == sorted(names), names)
        row("octane2")
        click()
        a.wait("shown", lambda: opened() == ["octane2"], 20, 0.2)
        check("one click selects the row and shows the machine", chrome()["selected"] == "octane2" and opened() == ["octane2"] and chrome()["main"] == "pages", [chrome()["selected"], opened(), chrome()["main"]])
        check("the title's subtitle is the state", chrome()["title"] == ["octane2", "Stopped"], chrome()["title"])
        row("octane2-b")
        click()
        a.wait("shown", lambda: opened() == ["octane2", "octane2-b"], 20, 0.2)
        check("a second click shows the second and keeps the first", chrome()["selected"] == "octane2-b" and opened() == ["octane2", "octane2-b"], [chrome()["selected"], opened()])
        check("the machine you left is not shown", not a.machine("octane2")["visible"] and a.machine("octane2-b")["visible"], [a.machine("octane2")["visible"], a.machine("octane2-b")["visible"]])
        key("Up")
        check("an arrow selects and shows", a.wait("row", lambda: chrome()["selected"] == "octane2" and a.machine("octane2")["visible"], 10, 0.2) is not None, [chrome()["selected"], a.state()["selection"]])
        check("and no key reaches the guest", a.machine("octane2")["inputs"] == 0 and a.machine("octane2-b")["inputs"] == 0, [a.machine("octane2")["inputs"], a.machine("octane2-b")["inputs"]])
        key("ctrl+shift+3")
        check("Ctrl+Shift+3 selects the third row", a.wait("row", lambda: chrome()["selected"] == "octane2-b", 10, 0.2) is not None, [chrome()["selected"], a.state()["selection"]])
        a.req("invoke machine.pointer-capture octane2-b")
        check("the pointer toggle follows the mode", a.wait("on", lambda: chrome()["pointer_toggle"], 5, 0.2) is not None, chrome()["pointer_toggle"])
        a.req("invoke machine.pointer-follow octane2-b")
        check("and goes up again", a.wait("off", lambda: not chrome()["pointer_toggle"], 5, 0.2) is not None, chrome()["pointer_toggle"])
        check("the bottom bar keeps its height while the machine is stopped", chrome()["bottom_bar"]["revealed"] and not chrome()["bottom_bar"]["size"], chrome()["bottom_bar"])
        check("the summary cards are 140 by 104", a.machine("octane2")["cards"] and all(s == [140, 104] for s in a.machine("octane2")["cards"]), a.machine("octane2")["cards"])
        shot("sidebar-selected")
        row("octane2-c")
        click(3)
        shown = a.wait("row menu", lambda: chrome()["row_menu"], 20, 0.2)
        check("a right click shows the row menu with its items", shown and chrome()["row_menu_items"] == ["Open in new window", "Show in Files", "Diagnostics", "Move to Trash…"], chrome())
        check("and selects the row", chrome()["selected"] == "octane2-c", chrome()["selected"])
        shot("sidebar-menu")
        key("Return")
        a.wait("window", lambda: a.state()["windows"] == 2, 20, 0.3)
        win = [w for w in a.state()["machine_windows"]]
        check("Open in new window gives that machine a window of its own", len(win) == 1 and win[0]["machine"] == "octane2-c" and a.machine("octane2-c")["window"] == win[0]["id"], [win, a.state()["windows"]])
        check("the row carries the window mark", {m["name"]: m["mark"] for m in chrome()["row_marks"]}["octane2-c"], chrome()["row_marks"])
        check("the library selection moved off it", a.state()["selection"] == "octane2-b", a.state()["selection"])
        row("octane2-c")
        click()
        check("selecting it again shows the page that says so", a.wait("page", lambda: chrome()["main"] == "own", 10, 0.2) is not None, chrome()["main"])
        shot("sidebar-own-window")
        a.req("activate own-window.back")
        a.wait("back", lambda: a.state()["windows"] == 1, 20, 0.3)
        check("Bring back closes the window and shows the machine here", chrome()["main"] == "pages" and chrome()["selected"] == "octane2-c" and a.machine("octane2-c")["visible"], [chrome()["main"], chrome()["selected"]])
        # The keyboard route: focus the selected row, then the Menu key and Shift+F10.
        row("octane2-b")
        click()
        for k in ("Menu", "shift+F10"):
            key(k)
            check(k + " opens the row menu", a.wait("row menu", lambda: chrome()["row_menu"], 20, 0.2) is not None, chrome())
            key("Escape")
            a.wait("menu closed", lambda: not chrome()["row_menu"], 20, 0.2)
    finally:
        a.stop()


def about():
    """About's cube steps to another photograph on the right arrow and on a
    Shift-click. The cube needs a hardware GPU; without one About is the stock
    dialog and there is nothing to step."""
    if mode != "x11":
        skip("about", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("invoke app.about")
        time.sleep(3)
        if "no cube" in open(os.path.join(out, "app.log")).read():
            skip("About's cube steps through the scenes", "no hardware GPU for the cube")
            return
        before = shot("about-0")
        key("Right")
        time.sleep(3)
        after = shot("about-1")
        r = sh("compare", "-metric", "AE", before, after, os.path.join(out, "about-diff.png"))
        check("the right arrow changes the cube's scene", int(float((r.stderr or "0").split()[0])) > 1000, r.stderr)

        def differs(one, two, name):
            return int(float((sh("compare", "-metric", "AE", one, two, os.path.join(out, name)).stderr or "0").split()[0]))

        # A drag turns the cube; released, it coasts and comes back to the pose it had.
        sh("xdotool", "mousemove", "700", "232", "mousedown", "1")
        for x in range(710, 800, 15):
            sh("xdotool", "mousemove", str(x), "240")
            time.sleep(0.05)
        dragged = shot("about-drag")
        sh("xdotool", "mouseup", "1")
        time.sleep(5)
        settled = shot("about-settled")
        moved, back = differs(after, dragged, "about-drag-diff.png"), differs(after, settled, "about-settled-diff.png")
        check("dragging the cube turns it", moved > 500, f"{moved} pixels differ")
        check("and it comes back to rest at the pose", back < 100, f"{back} pixels differ")
    finally:
        a.stop()



def hinv():
    """The About egg: typing hinv puts the host inventory in About's troubleshooting page. About is
    libadwaita's own dialog, with the cube in place of its icon where there is a GPU for it."""
    if mode != "x11":
        skip("hinv", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("invoke app.about")
        time.sleep(3)
        about = a.wait("About", lambda: a.req("about") if a.req("about").get("found") else None, 10, 0.5) or {}
        check("About names Origami and shows the full version", about.get("name") == "Origami" and re.fullmatch(r"Version [0-9]+\.[0-9]+\.[0-9]+(-rc[0-9]+)?(-[0-9]+-g[0-9a-f]+|-g[0-9a-f]+)?(-dirty)?", about.get("version", "")), about)
        shot("about-credits")
        type_text("hinv")
        got = a.wait("the inventory", lambda: (a.req("about").get("debug_info") or None), 30, 0.5) or ""
        check("typing hinv gives About the host inventory", "Main memory" in got or "Processor" in got, got[-300:])
    finally:
        a.stop()


def versions():
    """About lists the versions of the parts under its version line; a click or the keyboard
    copies them for a bug report, and the dialog says so."""
    if mode != "x11":
        skip("versions", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("invoke app.about")
        about = a.wait("About's versions", lambda: (lambda r: r if r.get("found") and r.get("versions") else None)(a.req("about")), 60, 0.5) or {}
        lines = (about.get("versions") or "").splitlines()
        shown = about.get("version", "").replace("Version ", "")
        check("About starts its versions with Origami's, as in the version line", lines and lines[0] == "Origami " + shown, about)
        check("About names QEMU as it names itself", len(lines) > 1 and re.fullmatch(r"QEMU \(sgi-origami [^)]+\)", lines[1]), lines)
        # A runtime without Instigator has no row for it; with one it comes last.
        check("About lists only the parts, Instigator last", lines and all(re.fullmatch(r"(Origami|QEMU|Iris|Instigator) \S.*", l) for l in lines) and all(not l.startswith("Instigator") for l in lines[:-1]), lines)
        check("the versions are one focusable control with a name", about.get("versions_focusable") and about.get("versions_label") == "Copy version information", about)
        time.sleep(1)
        b = a.req("about").get("versions_bounds")
        if b:
            pointer_to(b[0] + b[2] / 2, b[1] + b[3] / 2)
            click()
            time.sleep(0.5)
            text = a.req("clipboard").get("text") or ""
            check("a click copies every line and the system", text.splitlines()[:len(lines)] == lines and re.search(r", (x86_64|arm64)$", text.strip()), text)
            check("and says Copied", a.req("about").get("copied") == "Copied", a.req("about"))
            check("the feedback goes away", a.wait("feedback gone", lambda: a.req("about").get("copied") == "", 6, 0.5) is not None)
        else:
            check("the versions have a place in the dialog", False, about)
        a.req("focus about.versions")
        key("Return")
        check("the keyboard copies them too", a.wait("Copied", lambda: a.req("about").get("copied") == "Copied", 5, 0.2) is not None)
        a.wait("feedback gone", lambda: a.req("about").get("copied") == "", 6, 0.5)
        key("ctrl+c")
        check("Ctrl+C copies them from anywhere in the dialog", a.wait("Copied", lambda: a.req("about").get("copied") == "Copied", 5, 0.2) is not None)
        shot("about-versions")
    finally:
        a.stop()


def credits():
    """About's Acknowledgements and Licences sheets open, and Licences' search narrows its list."""
    if mode != "x11":
        skip("credits", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("credits acknowledgements")
        time.sleep(3)
        text = ocr(shot("credits-acknowledgements")).lower()
        check("Acknowledgements opens with what Origami is built on", "built on" in text and "qemu" in text, text[-300:])
        key("Escape")
        time.sleep(1)
        a.req("credits licences")
        time.sleep(3)
        type_text("ghostty")
        time.sleep(2)
        text = ocr(shot("credits-licences")).lower()
        check("Licences narrows to the searched component", "ghostty" in text and "general public license" not in text, text[-300:])
    finally:
        a.stop()


def cube():
    """The empty-window cube and About's cube draw, and draw again after the
    renderer's device is dropped (when a machine hides the empty window's cube)
    and made anew. Needs a hardware GPU for the cube."""
    if mode != "x11":
        skip("cube", "needs XTest")
        return
    create_machine("octane2")
    a = App()

    def spread(png, box):
        """The standard deviation of a crop: near 0 for a flat fill."""
        r = sh("convert", png, "-crop", box, "+repage", "-colorspace", "Gray", "-format", "%[fx:standard_deviation]", "info:")
        return float(r.stdout or 0)

    try:
        a.wait("library", lambda: a.state()["library"], 30)
        time.sleep(3)
        if "no cube" in open(os.path.join(out, "app.log")).read():
            skip("the cubes draw", "no hardware GPU for the cube")
            return
        empty = "200x200+840+553"
        check("the empty window's cube draws", spread(shot("cube-empty-1"), empty) > 0.03)
        a.req("open octane2")
        time.sleep(2)
        # The machine in a window of its own leaves the library's main area empty again.
        a.req("invoke window.open-in-new-window octane2")
        time.sleep(1)
        sh("wmctrl", "-c", ":ACTIVE:")
        time.sleep(3)
        check("and again after its device was dropped and made anew", spread(shot("cube-empty-2"), empty) > 0.03)
        a.req("invoke app.about")
        time.sleep(3)
        check("About's cube draws on the recreated device", spread(shot("cube-about"), "160x160+640+152") > 0.03)
    finally:
        a.stop()


def headless():
    """A machine with no display opens to its console: the running machine shows
    the console page, with the guest's serial output on it."""
    create_machine("origin200", "origin200-1")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open origin200")
        r = a.req("invoke machine.start origin200")
        check("start accepted", r.get("ok"), r)
        up = a.wait("Running", lambda: (a.machine("origin200") or {}).get("state") == "Running", 120, 0.5)
        check("a machine with no display runs without waiting for a picture", up is not None, a.machine("origin200"))
        m = a.machine("origin200")
        check("it shows the console page", m and m["page"] == "console", m and m["page"])
        check("the toggle and the panel are off: there is no screen to swap to", m["surface"] == "console" and not a.state()["enabled"]["view.console"] and not a.state()["enabled"]["view.console-panel"], [m["surface"], a.state()["enabled"]])
        got = a.wait("serial output", lambda: (a.machine("origin200")["console_stage"] or {}).get("received", 0) > 0, 600, 3)
        check("the guest's serial output is on it", got is not None, (a.machine("origin200")["console_stage"] or {}).get("screen"))
        shot("headless")
    finally:
        a.stop()


# The named set `tools/screenshots linux` collects into docs/images/app/.
DOCS_SHOTS = ["linux-library", "linux-engine", "linux-new-machine", "linux-starting", "linux-running", "linux-paused", "linux-cpu-panel",
              "linux-diagnostics", "linux-console", "linux-settings", "linux-about", "linux-acknowledgements", "linux-licences",
              "linux-install-assistant", "linux-ready-disk", "linux-network"]


def slug(title):
    return "-".join(w.lower() for w in re.split(r"[^0-9A-Za-z]+", title) if w)


def audit_dialogs(a, machine, fit):
    """Open Settings (each page), New Machine and the install assistant; with `fit` fail on any label cut short
    by an ellipsis. Returns the names the apps must agree on."""
    heading = (a.req("audit sidebar.heading").get("own") or [""])[0]
    a.req("invoke machine.settings " + machine)
    a.wait("the settings dialog", lambda: a.req("audit settings.dialog").get("found"), 30, 0.5)
    time.sleep(1)
    tabs = a.req("audit settings.dialog")["pages"]
    check("settings lists its pages", len(tabs) >= 7, tabs)
    for t in tabs:
        a.req("activate prefs.page." + slug(t))
        time.sleep(0.7)
        r = a.req("audit settings.dialog")
        if fit:
            check("no label is cut short on the %s page" % t, not r["ellipsized"], r["ellipsized"])
    a.req("activate settings.dialog")
    time.sleep(1)
    a.req("invoke machine.new")
    a.wait("the New Machine dialog", lambda: a.req("audit new.dialog").get("found") and a.req("audit new.dialog")["fields"], 30, 0.5)
    time.sleep(1)
    r = a.req("audit new.dialog")
    # An expander row lists its own title twice: once as the row, once as its header.
    fields = [f for i, f in enumerate(r["fields"]) if i == 0 or f != r["fields"][i - 1]]
    if fit:
        check("no label is cut short in New Machine", not r["ellipsized"], r["ellipsized"])
    a.req("activate new.dialog")
    time.sleep(1)
    a.req("invoke machine.install-irix " + machine)
    a.wait("the install assistant", lambda: a.req("audit install.window").get("steps"), 30, 0.5)
    steps = [re.sub(r"^\d+\.\s*", "", s) for s in a.req("audit install.window")["steps"]]
    a.req("activate install.window")
    time.sleep(1)
    about = a.req("about-text")
    return {"platform": "linux", "sidebar_heading": heading, "settings_tabs": tabs, "new_machine_fields": fields, "install_steps": steps,
            "about": about["about"], "dialog_titles": about["dialog_titles"], "toolbar_tooltips": about["toolbar_tooltips"]}


def layout():
    """No label in Settings or New Machine is cut short by an ellipsis at the smallest window the app allows."""
    if mode != "x11":
        skip("layout", "needs xdotool and wmctrl")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        time.sleep(2)
        # An X11 window cannot go below the minimum size its toolkit declares, so this is the smallest the app allows.
        for i in window_ids("Origami"):
            sh("xdotool", "windowsize", i, "1", "1")
        time.sleep(2)
        size = [sh("xdotool", "getwindowgeometry", i).stdout.split("Geometry:")[-1].strip() for i in window_ids("Origami")]
        print("window size at the minimum:", size, flush=True)
        check("the window really shrank", all(int(s.split("x")[0]) < 1000 for s in size), size)
        parity = audit_dialogs(a, "octane2", True)
        json.dump(parity, open(os.path.join(out, "linux-parity.json"), "w"), indent=1)
        check("the sidebar heading is Machines", parity["sidebar_heading"] == "Machines", parity)
    finally:
        a.stop()


def doc_shot(name, title="Origami"):
    """One window, cropped out of the screen, as the documentation's picture."""
    ids = window_ids(title)
    if not ids:
        check("a window titled %s to photograph for %s" % (title, name), False, sh("wmctrl", "-l").stdout)
        return
    # A window without focus draws in its backdrop state (dimmed header): raise it and check it has focus.
    sh("xdotool", "windowactivate", "--sync", ids[-1])
    time.sleep(0.5)
    focused = sh("xdotool", "getwindowfocus").stdout.strip()
    check("%s has focus when photographed" % name, focused == ids[-1], [focused, ids[-1]])
    g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", ids[-1]).stdout.split())
    root = shot("_root")
    p = os.path.join(out, name + ".png")
    sh("convert", root, "-crop", "%sx%s+%s+%s" % (g["WIDTH"], g["HEIGHT"], g["X"], g["Y"]), "+repage", "-strip", p)
    os.remove(root)
    check("saved " + name, os.path.exists(p), g)


def irix_settled(a, name, secs=1800):
    """IRIX has booted to its login screen: the picture, read off the emulator's own screendump, is no
    longer the PROM's, has many colours and has stopped changing."""
    t0 = time.time()

    def f():
        m = a.machine(name)
        if not m or m["state"] != "Running" or time.time() - t0 < 60 or m["idle_ms"] < 20000:
            return None
        c = a.req("compare menu-probe " + name)
        if "ppm" not in c:
            return None
        png = ppm_to_png(c["ppm"], "settle-probe")
        text = ocr(png)
        if "Start System" in text or "any key" in text:
            return None
        return c if int(sh("identify", "-format", "%k", png).stdout or 0) > 200 else None
    r = a.wait("IRIX booted", f, timeout=secs, step=10)
    check("IRIX booted to a settled picture in %d s" % (time.time() - t0), r is not None)
    return r


def docs():
    """The walkthrough in docs/app.md: one real session, each step photographed under its name.
    The console shot needs a second boot, after the first has set up NVRAM."""
    if mode != "x11":
        skip("docs", "needs XTest")
        return
    os.makedirs(lib, exist_ok=True)
    a = App()
    try:
        # The machine is made the way a user makes it: Ready-made disk in New Machine, downloaded once and cached.
        a.req("invoke machine.new")
        a.wait("the Octane2 model", lambda: a.req("activate new.model Octane2").get("ok"), 60, 0.5)
        # A model change reloads the disk list and resets the choice, so let that finish first.
        time.sleep(8)
        a.wait("Ready-made disk", lambda: a.req("activate new.disk.ready").get("ok"), 60, 1)
        a.wait("IRIX 6.5.30, 1.1 GB", lambda: a.req("activate new.release IRIX 6.5.30, 1.1").get("ok"), 60, 1)
        a.req("activate new.name octane2")
        time.sleep(2)
        doc_shot("linux-ready-disk")
        t0 = time.time()
        a.wait("Create", lambda: a.req("activate new.create").get("ok"), 30, 0.5)
        listed = a.wait("created", lambda: "octane2" in a.state()["library"], 2400, 5)
        # The machine is listed before its disk is copied in; the dialog closes when that is done.
        a.wait("the dialog to close", lambda: a.req("widget new.dialog").get("found") is False, 1800, 5)
        check("the ready-made disk was downloaded and copied in %d s" % (time.time() - t0), listed is not None)
        a.req("open octane2")
        a.wait("the System card", lambda: len((a.machine("octane2") or {}).get("cards") or []) == 3, 120, 1)
        time.sleep(2)
        doc_shot("linux-library")
        # Before the console is set to a serial line, so the assistant has no Method step, as on the other apps.
        a.req("invoke machine.settings octane2")
        a.wait("the Network page", lambda: a.req("activate prefs.page.network").get("ok"), 30, 0.5)
        a.wait("Bridged", lambda: a.req("activate settings.network.tap").get("ok"), 30, 0.5)
        time.sleep(3)
        doc_shot("linux-network")
        key("Escape")
        time.sleep(1)
        # The Install IRIX assistant at its Software step; the media is only chosen here, not fetched.
        a.req("invoke machine.install-irix octane2")
        for step in ("Release", "Discs"):
            a.wait(step, lambda: a.req("activate install.step").get("text") == step, 60, 0.5)
            a.wait("Continue", lambda: a.req("widget install.continue").get("sensitive"), 60, 0.5)
            a.req("activate install.continue")
        a.wait("Software", lambda: a.req("activate install.step").get("text") == "Software", 60, 0.5)
        a.wait("the packages", lambda: a.req("widget install.addon.mipspro").get("found"), 60, 0.5)
        time.sleep(2)
        doc_shot("linux-install-assistant")
        a.req("activate install.window")
        time.sleep(1)
        # New Machine: the Engine list open, then iris chosen and a name typed.
        a.req("invoke machine.new")
        time.sleep(2)
        key("Return")
        time.sleep(1)
        doc_shot("linux-engine")
        key("Down")
        key("Return")
        time.sleep(1)
        key("Tab")
        key("Tab")
        type_text("indy")
        time.sleep(1)
        doc_shot("linux-new-machine")
        key("Escape")
        time.sleep(1)
        # The dialog's close leaves a focus ring on the + button; a click on the empty page takes it away.
        pointer_to(900, 700)
        click()
        # The start is photographed the moment the machine reads Starting, with the window found and focused beforehand.
        sh("xdotool", "windowactivate", "--sync", window_ids("Origami")[-1])
        g = dict(l.split("=") for l in sh("xdotool", "getwindowgeometry", "--shell", window_ids("Origami")[-1]).stdout.split())
        # The window repaints a moment after the state changes, so each try waits a little longer; a try whose
        # picture does not say Starting is thrown away with its boot.
        for delay in (0.2, 0.4, 0.7, 1.0):
            a.req("invoke machine.start octane2")
            a.wait("Starting", lambda: (a.machine("octane2") or {}).get("state") == "Starting", 15, 0.02)
            time.sleep(delay)
            root = shot("_root")
            after = (a.machine("octane2") or {}).get("state")
            p = os.path.join(out, "linux-starting.png")
            sh("convert", root, "-crop", "%sx%s+%s+%s" % (g["WIDTH"], g["HEIGHT"], g["X"], g["Y"]), "+repage", "-strip", p)
            os.remove(root)
            if after == "Starting" and "Starting" in ocr(p):
                break
            a.req("invoke machine.force-quit octane2")
            a.wait("stopped", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
            time.sleep(1)
        check("the starting picture was taken while the machine read Starting", after == "Starting" and "Starting" in ocr(p), after)
        irix_settled(a, "octane2")
        doc_shot("linux-running")
        a.req("invoke machine.pause octane2")
        a.wait("Paused", lambda: a.machine("octane2")["state"] == "Paused", 60, 0.2)
        time.sleep(1)
        doc_shot("linux-paused")
        a.req("invoke machine.resume octane2")
        a.wait("Running", lambda: a.machine("octane2")["state"] == "Running", 60, 0.2)
        a.req("invoke view.cpu-load octane2")
        a.wait("CPU rows", lambda: (a.machine("octane2")["cpu_panel"]["rows"] or None), 20, 0.5)
        time.sleep(2)
        doc_shot("linux-cpu-panel")
        a.req("invoke view.cpu-load octane2")
        a.req("invoke window.diagnostics octane2")
        diagnostics_window(a, "octane2")
        doc_shot("linux-diagnostics", "Diagnostics")
        sh("wmctrl", "-c", "Diagnostics")
        a.req("invoke machine.force-quit octane2")
        a.wait("stopped", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
        sh(origami, "config", "nvram", "-m", os.path.join(lib, "octane2"), "set", "console=d")
        a.req("invoke machine.start octane2")
        a.wait("Running", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        # The console is opened once IRIX has had time to boot, so its window shows only this run's output.
        t0 = time.time()
        time.sleep(100)
        a.req("invoke window.console octane2")
        a.wait("console window", lambda: window_ids("Console"), 30, 0.3)
        probe = lambda: (a.machine("octane2") or {}).get("console")
        up = a.wait("the login prompt", lambda: probe() and "login:" in probe()["screen"], 1800, 5)
        check("the serial console reached IRIX's login prompt in %d s" % (time.time() - t0), up is not None, probe() and probe()["screen"])
        time.sleep(3)
        doc_shot("linux-console", "Console")
        sh("wmctrl", "-c", "Console")
        a.req("invoke machine.force-quit octane2")
        a.wait("stopped", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5)
        a.req("invoke machine.settings octane2")
        time.sleep(3)
        doc_shot("linux-settings")
        key("Escape")
        time.sleep(1)
        a.req("invoke app.about")
        time.sleep(3)
        doc_shot("linux-about")
        key("Escape")
        time.sleep(1)
        a.req("credits acknowledgements")
        time.sleep(3)
        doc_shot("linux-acknowledgements")
        key("Escape")
        time.sleep(1)
        a.req("credits licences")
        time.sleep(3)
        doc_shot("linux-licences")
        key("Escape")
        time.sleep(1)
        json.dump(audit_dialogs(a, "octane2", False), open(os.path.join(out, "linux-parity.json"), "w"), indent=1)
        for n in DOCS_SHOTS:
            check("%s.png exists" % n, os.path.exists(os.path.join(out, n + ".png")))
    finally:
        a.stop()


def stop_captured():
    """A machine that has shown no picture for 25 s stops while it holds the mouse: the screen gives way to
    the hero as input is released. That once looped inside GTK (a Gtk-CRITICAL flood, the app stopped answering)."""
    if mode != "x11":
        skip("stop-captured", "needs XTest")
        return
    create_machine("octane2")
    a = App()
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        t0 = time.time()
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        a.wait("a picture", lambda: (a.machine("octane2") or {}).get("size", [0])[0] > 0, 300, 1)
        # Past 25 s after the start, a machine with no picture shows "No picture", not "Starting".
        time.sleep(max(0, 27 - (time.time() - t0)))
        screen_up(a, "octane2")
        # The page fading out is drawn on top for a moment, but a press belongs to the one coming in.
        x, y = screen_centre(a, "octane2")
        reach = lambda: a.req("reach %d %d octane2" % (x, y))
        a.req("surface console octane2")
        a.wait("the console", lambda: (r := reach()).get("visible") == "console" and not r.get("running"), 10, 0.01)
        a.req("surface screen octane2")
        r = a.wait("the screen to start fading in", lambda: (r := reach()).get("visible") == "screen" and r, 10, 0.005)
        check("a press while the screen fades in reaches the screen", r and r.get("running") and r.get("page") == "screen", r)
        a.req("invoke machine.pointer-capture octane2")
        pointer_to(*screen_centre(a, "octane2"))
        time.sleep(0.5)
        click()
        check("the mouse is captured", a.wait("capture", lambda: a.machine("octane2")["captured"], 10, 0.2), a.machine("octane2"))
        a.req("invoke machine.force-quit octane2")
        # The flood blocks the app's main thread, so look at the log before asking it anything.
        time.sleep(3)
        size = os.path.getsize(os.path.join(out, "app.log"))
        if size > 1000000:
            check("the app log has no Gtk-CRITICAL", False, "app.log grew to %d bytes in 3 s" % size)
            a.proc.kill()
            return
        check("the machine stops while it holds the mouse", a.wait("down", lambda: (a.machine("octane2") or {}).get("state") == "Stopped", 60, 0.5))
        time.sleep(1)
        with open(os.path.join(out, "app.log"), errors="replace") as f:
            log = f.read(1000000)
        check("the app log has no Gtk-CRITICAL", "-CRITICAL" not in log, log.count("-CRITICAL"))
    finally:
        a.stop()


def supplied_prom():
    """An Indigo needs a PROM file nobody can download, so its dialog asks for one."""
    a = App()
    try:
        prom = os.path.join(work, "indigo.bin")
        with open(prom, "wb") as f:
            f.write(bytes(512 << 10))
        a.req("invoke machine.new")
        a.wait("the dialog", lambda: a.req("activate new.model Octane2").get("ok"), 60, 0.5)
        a.req("activate new.name indigo")
        a.req("activate new.disk.none")
        create = lambda: a.req("widget new.create").get("sensitive")
        ready = a.wait("Create", create, 30, 0.5)
        check("an Octane2 needs no PROM", ready and not a.req("widget new.prom").get("mapped"))
        r = a.req("activate new.model IRIS Indigo")
        shown = a.wait("the PROM row", lambda: a.req("widget new.prom").get("mapped"), 30, 0.5)
        time.sleep(2)
        check("an Indigo waits for its PROM", shown and not create(), [r, a.req("widget new.create")])
        a.req("pick " + prom)
        a.req("activate new.prom")
        check("a chosen PROM lets it be created", a.wait("Create", create, 30, 0.5), a.req("widget new.prom"))
        shot("new-machine-prom")
        a.req("activate new.create")
        listed = a.wait("created", lambda: "indigo" in a.state()["library"], 120, 1)
        check("the Indigo is created", listed, a.state()["library"])
    finally:
        a.stop()


def capture_refused():
    """The pointer lock needs a connection of its own to the X server. With the server out of connections
    the capture must be refused and say why, not entered with no lock."""
    if mode != "x11":
        skip("capture-refused", "needs the X server's connection limit")
        return
    create_machine("octane2")
    a = App()
    held = []
    try:
        a.wait("library", lambda: a.state()["library"], 30)
        a.req("open octane2")
        a.req("invoke machine.start octane2")
        a.wait("up", lambda: (a.machine("octane2") or {}).get("state") == "Running", 120, 0.5)
        a.wait("a picture", lambda: (a.machine("octane2") or {}).get("size", [0])[0] > 0, 300, 1)
        screen_up(a, "octane2")
        # Xvfb takes 256 clients; the ones past that are accepted and closed at once.
        path = "/tmp/.X11-unix/X" + os.environ["DISPLAY"][1:].split(".")[0]
        for _ in range(300):
            c = socket.socket(socket.AF_UNIX)
            c.connect(path)
            held.append(c)
        a.req("invoke machine.capture-mouse octane2")
        m = a.machine("octane2")
        check("with no connection for the lock the pointer is not captured", not m["captured"] and not m["pointer_locked"], m)
        with open(os.path.join(out, "app.log"), errors="replace") as f:
            check("the app says why", "the pointer was not captured" in f.read(1000000))
        for c in held:
            c.close()
        held = []
        # The server frees the connections as it notices them closed; capture again until it has room.
        def capture_again():
            if not a.machine("octane2")["captured"]:
                a.req("invoke machine.capture-mouse octane2")
            return a.machine("octane2")["captured"]
        a.wait("room for the lock", capture_again, 10, 0.2)
        m = a.machine("octane2")
        check("once the server has room the pointer is captured with its lock", m["captured"] and m["pointer_locked"], m)
    finally:
        for c in held:
            c.close()
        a.stop()


def crash_report():
    """A crash leaves every thread's stack and the app's log, and still ends the app with its signal."""
    a = App({"LP_NUM_THREADS": "2"})
    a.state()
    a.proc.send_signal(signal.SIGSEGV)
    try:
        rc = a.proc.wait(timeout=180)
    except subprocess.TimeoutExpired:
        a.proc.kill()
        rc = None
    check("the app dies of the signal that hit it", rc == -signal.SIGSEGV, rc)
    trace = open(os.path.join(out, "backtrace.txt")).read()
    check("the backtrace shows the crash and every thread", "<signal handler called>" in trace and "origami_gtk::main" in trace and trace.count("\nThread ") > 1, trace[-2000:])


SCENARIOS = {"crash-report": crash_report, "library-close": library_close, "stopped": stopped, "keys": keys, "restore": restore, "layout": layout, "docs": docs, "headless": headless, "cube": cube, "hinv": hinv, "versions": versions, "about": about, "credits": credits, "console": console, "diagnostics": diagnostics, "sidebar": sidebar, "frames": frames, "popout": popout, "settings": settings, "engines": engines, "modules": modules, "install": install, "library-folder": library_folder, "upgrade": upgrade, "hidpi": hidpi, "sharp": sharp, "behaviour": behaviour, "late-resize": late_resize, "actual-size-loop": actual_size_loop, "first-light": first_light, "captures-misc": captures_misc, "captures-alerts": captures_alerts, "captures-saving": captures_saving, "captures-leftrunning": captures_leftrunning, "stop-captured": stop_captured, "capture-refused": capture_refused, "supplied-prom": supplied_prom, "cards": cards, "row-state": row_state, "drops": drops, "forms": forms, "remove": remove, "shortcuts": shortcuts, "empty": empty, "pointer": lambda: first_light(True), "gpu-handoff": lambda: first_light(True, gpu=True)}
try:
    SCENARIOS[scenario]()
finally:
    json.dump(results, open(os.path.join(out, "results.json"), "w"), indent=1)
sys.exit(1 if failed else 0)
