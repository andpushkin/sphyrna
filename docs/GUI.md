# The window program

`sphyrna-gui` shows the machines of sphyrna in windows, in the way that VirtualBox does. It is a package of its own that
needs the package `sphyrna`, so that servers do not get a desktop's libraries.

    sudo apt install sphyrna-gui

![The main window](gui.png)

## What it does

| In VirtualBox | Here |
|---|---|
| List of machines with their states | The same, looked at once a second, whoever started them |
| New | One dialog: a CD, a disk or a kernel to start from, a new disk, memory, processors |
| Settings | General, System, Storage, Network, Shared folders |
| Start, headless start, detachable start | *Start*, and *Start without a window*. Every machine is detachable |
| Pause, Reset, Power off | The same, in the list and in the machine's window |
| Full screen, scaled | A button in the machine's window for each: the whole screen, and letters as large as fit |
| Preview | A small live picture of the console. A click opens the window |
| Logs | What was on the console, of this time and the time before |
| NAT with port forwarding | The same |
| Bridged adapter | *Bridge*, to a card or a bridge of this computer. An administrator has to allow it once, and the button *Allow…* asks for the password. [Not for wireless cards](NETWORK.md) |
| Remove | The same, with or without the disks |

What a machine has on its screen is text: the text screen of a PC or the serial port, and a button changes between them.
There are no pictures, so no desktop in the guest, as sphyrna itself has no graphics card. There are no snapshots, no clones, no
sound, no USB, and no button that asks the guest to shut down: `poweroff` in the guest does that.

## Where things are

    ~/.local/share/sphyrna/machines/NAME/machine.json     the settings
    ~/.local/share/sphyrna/machines/NAME/disk.raw         a disk that was made for it. It only takes the room that is used
    ~/.local/share/sphyrna/machines/NAME/console.log      what was on the console; console.old.log is the time before

The settings are only what `sphyrna boot` is told. `sphyrna-gui --start NAME` starts a machine without a window, as for a script.
Shared folders are mounted in the guest with `mount -t virtiofs NAME /mnt`.

## How it works

    sphyrna-gui  ──socket──  sphyrna-gui --keep NAME  ──terminal──  sphyrna boot ...
     windows                  one for each machine                   the machine

The windows are only for looking. A machine belongs to its *keeper*, a small process without windows that is started with it: that
gives it a terminal of 80 by 25, remembers the last MiB of what was on it, writes the log, starts the machine again when the guest
wants a reset, and waits at a socket in `$XDG_RUNTIME_DIR/sphyrna`, where only the same person gets in. A window that is opened later
gets what was there before and then all that comes. So windows can be closed, and the whole program can end or be updated, while
machines go on.

- A paused machine is a stopped process (`SIGSTOP`), and uses no processor at all.
- Ctrl-A is a command for `sphyrna boot`, so the keeper doubles it when it is typed: the guest gets every key.
- The file of a disk, a CD or a kernel is read before it is used, with the same code that the machine starts from
  (`crates/sphyrna-machine`). So the dialog says at once whether a machine can start from it, and for which kind of computer. For
  formats that sphyrna does not read, such as qcow2, it says what to do.
- There is no `unsafe` in the program itself.

## Building it

It is no part of the workspace, as GPUI and what that needs are more than 800 crates, and nobody who works on the emulator has to
wait for them. `gui/in-container.sh` has the libraries:

    gui/in-container.sh cargo test            the tests
    gui/in-container.sh tests/look.py         clicks through the windows on a virtual display, and makes pictures of them
    packaging/build-gui.sh                    the packages, in dist-gui/
