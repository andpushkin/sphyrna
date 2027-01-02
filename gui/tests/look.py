#!/usr/bin/env python3
"""Clicks through the windows of sphyrna-gui on a virtual display, checks what happens, and makes pictures.

   gui/in-container.sh tests/look.py [IMAGE [WORDS]]

Without an image the machine is a script that talks like one. With an image it is a real one, which $SPHYRNA runs, and
WORDS are what has to be on its console in the end. The pictures are in gui/target/look.
"""
import json, os, pathlib, re, shutil, socket, subprocess, sys, tempfile, time

here = pathlib.Path(__file__).resolve().parent.parent
out = here / "target/look"
shutil.rmtree(out, ignore_errors=True)
out.mkdir(parents=True)
image, words = (sys.argv[1:] + [None, None])[:2]
home = pathlib.Path(tempfile.mkdtemp(prefix="look"))
(home / "run").mkdir(mode=0o700)
env = dict(os.environ, HOME=str(home), XDG_DATA_HOME=str(home / "data"), XDG_RUNTIME_DIR=str(home / "run"), DISPLAY=":77", GPUI_KIT_DRIVER=f"socket:{home}/driver")
env.pop("WAYLAND_DISPLAY", None)
# The program that asks for an administrator's password. This one says what it was asked for, and that nobody knew it.
(home / "bin").mkdir()
(home / "bin/pkexec").write_text(f"#!/bin/sh\necho \"$*\" > {home}/asked; echo Not authorized. >&2; exit 126\n")
(home / "bin/pkexec").chmod(0o755)
env["PATH"] = f"{home}/bin:{env['PATH']}"
if not image:
    script = home / "sphyrna"
    script.write_text("""#!/bin/sh
stty raw -echo
printf 'hello from a machine: %s\\r\\n\\033[1;32mgreen\\033[0m \\033[44m blue \\033[0m\\r\\nlogin: ' "$*"
while c=$(dd bs=1 count=1 2>/dev/null | od -An -tx1); do
    case $c in ' 01') c=$(dd bs=1 count=1 2>/dev/null); [ "$c" = x ] && { printf '\\r\\noff\\r\\n'; exit 0; } ;; ' 0d') printf '\\r\\n# ' ;; *) printf "\\\\$(printf %03o 0x${c# })" ;; esac
done
""")
    script.chmod(0o755)
    env["SPHYRNA"] = str(script)
    image = str(home / "debian-13.iso")
    # A CD, and a disk with a boot loader for arm64 is too much for a script: a kernel is known by four letters.
    with open(image, "wb") as f:
        f.seek(0x202); f.write(b"HdrS"); f.truncate(1 << 20)
    words = "hello from a machine"

started = []
def run(*a, **k):
    p = subprocess.Popen(a, **k); started.append(p); return p
class Driver:
    def __init__(self, path):
        self.s = until(lambda: self.connect(path), "the driver", 60); self.f = self.s.makefile("rw")
    def connect(self, path):
        s = socket.socket(socket.AF_UNIX)
        try: s.connect(path); return s
        except OSError: return None
    def ask(self, line):
        self.f.write(line + "\n"); self.f.flush()
        return json.loads(self.f.readline())
    def __call__(self, line):
        a = self.ask(line)
        if not a.get("ok"): raise SystemExit(f"{line}: {a}")
        return a
def until(f, what, seconds=30):
    end = time.time() + seconds
    while time.time() < end:
        x = f()
        if x: return x
        time.sleep(0.2)
    raise SystemExit(f"waited {seconds} s for {what}")

def buttons(d):
    """Those of the window: larger, as before, hidden."""
    def size(): w = d("windows")["windows"][0]; return w["width"], w["height"]
    before = size()
    d("click id:window-large"); until(lambda: size()[0] > before[0], "a larger window", 10)
    d("click id:window-large"); until(lambda: size() == before, "the size from before", 10)
    def hidden(): return not subprocess.run(["xdotool", "search", "--onlyvisible", "--name", "^sphyrna$"], env=env, capture_output=True, text=True).stdout.strip()
    assert not hidden()
    d("click id:window-hide"); until(hidden, "the window to hide", 10)
    subprocess.run(["sh", "-c", "xdotool search --name '^sphyrna$' | tail -1 | xargs xdotool windowmap"], env=env, check=True)
    until(lambda: not hidden(), "the window to come back", 10)

def main():
    run("Xvfb", ":77", "-screen", "0", "1280x900x24", "-noreset", stderr=subprocess.DEVNULL)
    until(lambda: os.path.exists("/tmp/.X11-unix/X77"), "the display")
    # As on a desktop: somebody who manages windows and puts them together. To one that cannot do both the windows leave
    # their title bars.
    run("dbus-run-session", "xfwm4", "--compositor=on", env=env, stdout=open(out / "xfwm4.log", "w"), stderr=subprocess.STDOUT)
    until(lambda: "_GTK_FRAME_EXTENTS" in subprocess.run(["xprop", "-root", "_NET_SUPPORTED"], env=env, capture_output=True, text=True).stdout, "xfwm4")
    app = run(str(here / "target/debug/sphyrna-gui"), env=env)
    d = Driver(f"{home}/driver")
    count, title = [0], ["^sphyrna$"]
    def picture(name):
        d("wait 400"); d("frame 2"); count[0] += 1
        # There is nobody else who puts windows on top of each other.
        window = subprocess.run(["xdotool", "search", "--name", title[0]], env=env, check=True, capture_output=True, text=True).stdout.split()[-1]
        subprocess.run(["xdotool", "windowraise", window], env=env, check=True)
        time.sleep(0.5)
        subprocess.run(["import", "-window", window, f"{out}/{count[0]:02}-{name}.png"], env=env, check=True)
    machines = home / "data/sphyrna/machines"
    def console(): return b"".join(p.read_bytes() for p in machines.glob("*/console.log")).decode(errors="replace")

    until(lambda: d.ask("find label:New").get("ok"), "the window")
    picture("empty")
    buttons(d)
    # A new machine, named for what it starts from
    name = os.path.basename(image).split("-")[0].capitalize() + " test"
    d("click label:New"); d("wait 400")
    d('click id:"Start from"'); d(f"type {image}"); d("wait 300")
    d("click id:Name"); d("key ctrl-a"); d(f"type {name}")
    picture("new")
    d("click label:Make")
    made = until(lambda: list(machines.glob("*/machine.json")), "the settings of the machine")[0]
    m = json.loads(made.read_text())
    assert m["name"] == name and made.parent.name == name.replace(" ", "-"), m
    until(lambda: re.search(words, console()), f"{words!r} on the console", 240)
    windows = until(lambda: (lambda w: w if len(w) == 2 else None)(d("windows")["windows"]), "the window of the machine")
    def at(window): title[0] = f"^{name}" if window == machine else "^sphyrna$"; d(f"target {window}")
    # The first one is there from the beginning.
    manager, machine = sorted(w["id"] for w in windows)
    at(machine); picture("machine")
    d("click 400 300"); d("type echo it types"); d("key enter"); d("wait 800")
    until(lambda: "echo it types" in console(), "what was typed"); picture("typed")
    # Paused and on
    socket_file = next((home / "run/sphyrna").glob("*.sock"))
    d("click id:pause"); d("wait 600"); d("find id:resume"); picture("paused")
    at(manager); d("wait 1200"); picture("manager")
    at(machine); d("click id:resume"); d("wait 400"); d("find id:pause")
    # The settings, each page
    at(manager)
    d("click id:settings")
    for page in ["System", "Storage", "Network", "Shared folders"]:
        d("wait 300"); d(f'click id:"page-{page}"')
        if page == "Network":
            d("click id:bridge"); d("find id:on-eth0"); d("click id:allow-eth0")
            until(lambda: (home / "asked").exists() and (home / "asked").read_text().endswith("sphyrna bridge eth0\n"), "the question for a password", 10)
            picture("settings-bridge"); d("click id:nat"); d("wait 200")
            d("click id:add-port"); d("wait 200")
            first = d.ask('find label:"Port of this computer"'); assert first.get("ok"), first
            d('click label:"Port of this computer"'); d("type 2222"); d('click label:"Port of the machine"'); d("type 22")
        picture("settings-" + page.split()[0].lower())
    d("click id:save")
    until(lambda: json.loads(made.read_text())["forwards"] == [{"address": "", "host": 2222, "guest": 22}], "the new port in the settings")
    # The full screen and back, and closing, which asks first
    at(machine)
    width = lambda: next(w["width"] for w in d("windows")["windows"] if w["id"] == machine)
    before = width(); d("click id:full"); until(lambda: width() == 1280, "the full screen", 10); picture("full")
    d("click id:full"); until(lambda: width() == before, "the window again", 10)
    d("click id:window-close"); d("wait 500"); d("find id:go-on"); picture("close"); d("click id:cancel")
    # Off, by the button of the window
    d("wait 500"); at(machine); d("click id:power-off"); d("wait 400"); picture("power-off"); d("click id:yes")
    until(lambda: not socket_file.exists(), "the end of the machine")
    until(lambda: len(d("windows")["windows"]) == 1, "the end of its window")
    at(manager); d("wait 1200"); picture("off")
    d("click label:Log"); picture("log"); d("click label:Details")
    d("appearance dark"); picture("dark")
    print("passed; the pictures are in", out)
    d.ask("quit")

try: main()
finally:
    for p in reversed(started): p.terminate()
    for p in started: p.wait()
    shutil.rmtree(home, ignore_errors=True)
