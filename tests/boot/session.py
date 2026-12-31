#!/usr/bin/env python3
"""Boot, log in on the serial console, run commands, power off. Prints how long each part took.
   session.py LIMIT COMMAND... -- MACHINE [ARGUMENT...]
The user is `ubuntu`, the password is that in PASSWORD, or `ubuntu`.
With SHELL_ONLY=1 the machine must have been told init=/bin/bash: no other program disturbs measurements."""
import os, pty, re, select, sys, time
limit = float(sys.argv[1]); cut = sys.argv.index("--"); todo = sys.argv[2:cut]; cmd = sys.argv[cut + 1:]
start = time.time(); pid, fd = pty.fork()
if pid == 0: os.execvp(cmd[0], cmd)
log = open(os.environ.get("LOG", "/dev/null"), "wb"); text = b""
def wait(pattern):
    global text
    while True:
        m = re.search(pattern, text)
        if m: before = text[:m.start()]; text = text[m.end():]; return before.decode(errors="replace")
        if time.time() - start > limit: print("time is up, waiting for", pattern, "after", text[-300:]); os.kill(pid, 9); sys.exit(1)
        if select.select([fd], [], [], 1)[0]:
            try: d = os.read(fd, 65536)
            except OSError: d = b""
            if not d: return None
            log.write(d); log.flush(); text += re.sub(rb"\x1b\[[0-9;?]*[a-zA-Z]|\x1b\][^\x07\\\\]*(\x07|\x1b\\\\)|\r", b"", d)
def say(s): os.write(fd, s.encode() + b"\n")
def note(what): print(f"{time.time() - start:7.2f} s  {what}", flush=True)
wait(rb"as init process"); note("kernel is up")
alone = "SHELL_ONLY" in os.environ
if alone: wait(rb"# ")
else:
    wait(rb"\w login: "); note("login prompt")
    say("ubuntu"); wait(rb"Password: "); say(os.environ.get("PASSWORD", "ubuntu")); wait(rb"\$ "); note("logged in")
# Written so that the echo of this line is not taken for the prompt itself.
say("stty -echo; bind 'set enable-bracketed-paste off'; unset PROMPT_COMMAND PS0; PS1='#g''o# '"); wait(rb"#go# ")
for c in todo:
    say(c); t = time.time(); out = wait(rb"#go# "); print(f"--- {c}   [{time.time() - t:.2f} s]\n{out.strip()}", flush=True)
say("mount -t proc proc /proc; echo o > /proc/sysrq-trigger" if alone else "sudo poweroff"); t = time.time(); wait(rb"(?i)power down"); note("power down"); wait(rb"never appears")
_, status = os.waitpid(pid, 0); note(f"ended, exit code {os.waitstatus_to_exitcode(status)}")
