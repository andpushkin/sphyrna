#!/usr/bin/env python3
"""Boots Alpine's `virt` CD by any emulator, and times its way to the login and a few jobs by the clock of this computer.

    cd.py LIMIT -- COMMAND

SCALE=0.1 makes the jobs smaller, for slow machines. LIMIT is in seconds, for all of it. The machine has to use its serial port. What was
compared, each after `taskset -c 7` (without that, and with thread=multi -smp 8, for all processors):

    sphyrna boot alpine-virt-3.25.1-x86_64.iso --net --append console=ttyS0
    qemu-system-x86_64 -M q35 -cpu Haswell -accel tcg,thread=single -m 2048 -nographic -no-reboot -bios OVMF.fd
        -drive file=alpine-virt-3.25.1-x86_64.iso,format=raw,if=virtio,readonly=on -nic user,model=virtio-net-pci
    sphyrna boot alpine-virt-3.25.1-aarch64.iso --net --interp --append console=ttyS0
    qemu-system-aarch64 -M virt,gic-version=3,dtb-randomness=off -cpu cortex-a76 and the rest as above, with AAVMF_CODE.no-secboot.fd"""
import codecs,fcntl,os,pty,re,select,signal,struct,sys,termios,time
limit=float(sys.argv[1]); K=float(os.environ.get("SCALE","1")); cmd=sys.argv[3:]
R=int(200000*K); M=int(60e6*K); G=int(12e6*K); T=int(300*K)
JOBS=[(f"shell loop, {R:,} rounds",f"i=0; while [ $i -lt {R} ]; do i=$((i+1)); done"),
 (f"sha256sum of {M/1e6:.0f} MB",f"head -c {M} /dev/zero | sha256sum"),
 (f"gzip of {G/1e6:.1f} MB","cat /tmp/b | gzip | wc -c"),
 (f"/bin/busybox {T} times",f"for i in $(seq {T}); do /bin/busybox true; done"),
 (f"sha256sum of {M/1e6:.0f} MB, 8 at once",f"for i in 1 2 3 4 5 6 7 8; do head -c {M} /dev/zero | sha256sum & done; wait"),
 ("read 60 MB from the CD","dd if=/dev/vda of=/dev/null bs=1M count=60 iflag=direct 2>/dev/null")]
t0=time.monotonic(); pid,fd=pty.fork()
if pid==0:
    fcntl.ioctl(0,termios.TIOCSWINSZ,struct.pack("HHHH",25,80,0,0)); os.execvp(cmd[0],cmd)
dec=codecs.getincrementaldecoder("utf-8")("replace").decode; text=""
def wait(p):
    global text
    while not (m:=re.search(p,re.sub(r"\x1b\[[0-9;?]*[A-Za-z]","",text))):
        left=t0+limit-time.monotonic()
        if left<=0 or not select.select([fd],[],[],left)[0]: print("FAILED at",p,repr(text[-600:])); os.kill(pid,signal.SIGKILL); sys.exit(1)
        text+=dec(os.read(fd,65536))
    text=""; return time.monotonic()
def say(s): os.write(fd,(s+"\r").encode())
print(f"{'boot loader':32}{wait('Booting .Linux virt')-t0:8.2f}"); print(f"{'login':32}{wait('localhost login:')-t0:8.2f}",flush=True)
say("root"); wait("localhost:~# "); say("stty -echo; for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15; do cat /bin/busybox; done | head -c "+str(G)+" > /tmp/b; PS1=; echo re''ady"); wait("ready")
for name,job in JOBS:
    say("echo be''gin; "+job+"; echo en''d"); a=wait("begin"); print(f"{name:32}{wait('end')-a:8.2f}",flush=True)
os.kill(pid,signal.SIGTERM); time.sleep(.3)
try: os.kill(pid,signal.SIGKILL)
except OSError: pass
