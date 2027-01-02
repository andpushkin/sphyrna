# The network of a machine

A machine has no network card, or one that is attached in one of two ways:

| | `--net` (NAT) | `--bridge NETWORK` |
|---|---|---|
| The machine is | behind this computer, as behind a router | a computer of its own on the network of this one |
| Its address | 10.0.2.15, always | from the network, by DHCP or as you set it |
| It reaches | what you can reach, but for this computer's loopback address | every computer on the network, and what is behind its router |
| It is reached | through ports that you lead to it: `--forward 2222=22` | by all computers on the network, at its address |
| IPv6, and what is neither TCP nor UDP | no | yes |
| Needs | nothing | Linux, an administrator who allows it once, and a network with a cable |

## A bridge

    sphyrna bridge                        which networks there are, and whether you may use them
    sudo sphyrna bridge eth0              allow yourself to connect machines to this one
    sphyrna boot ubuntu.raw --bridge eth0

`NETWORK` is the name of one of these:

- **A network card** (`eth0`, `enp3s0`). The machine sends and hears with the card directly, and the settings of this computer stay as they are. The machine and
  *this* computer do not reach each other that way, only all others: what a card sends goes to the cable, and not back in. Use a bridge if you need that.
- **A bridge of Linux** (`br0`). The machine gets a port on it, and reaches this computer and all others. NetworkManager, netplan and systemd-networkd can make a
  bridge that a card belongs to; those of Docker and libvirt (`docker0`, `virbr0`) are bridges too, with only this computer on the other side.

**Wireless cards do not work.** A base station only takes packets from computers that have logged in, and the machine has not. VirtualBox hides machines
behind the address of the card for that; sphyrna does not do that. Use NAT there.

The address of the machine's card is made from this computer's `/etc/machine-id` and the path of its first disk, or of its kernel if it has none. So it is the same each time, and a
router gives it the same number. Two machines from the same image need one of their own: `--bridge eth0,52:54:00:12:34:56`. It has to begin with `52:54:00`.

## Who may do that

Only an administrator may connect something to a network. `sphyrna` has no such rights and gets none. There is a program of 200 lines for it,
`/usr/lib/sphyrna/sphyrna-bridge`, which belongs to root and runs as root (*setuid*). It opens one connection, gives it to `sphyrna` and ends. It refuses everybody
until an administrator has allowed it in `/etc/sphyrna/bridge.conf`, which `sudo sphyrna bridge` writes:

    eth0 1000
    br0 everybody

Each line has a network and the number of a user. To take it back, remove the line. Who never wants it can take the rights away: `sudo chmod u-s /usr/lib/sphyrna/sphyrna-bridge`.
The `.tar.gz` cannot give a program rights, so there it takes `sudo chown root sphyrna-bridge && sudo chmod u+s sphyrna-bridge`.

Before it does anything, the program reads the rule, and then becomes the user again but for the rights to change networks and to open raw sockets.
What the user gets on a card only hears what is for the machine's own address, for groups and for everybody. The kernel checks that, and the filter cannot be removed, so nobody
can listen to what is for this computer or for others. The address cannot be that of the card itself.

**What an administrator should know:** whoever is allowed can *send* anything to that network, also with the address of another computer, as with every machine
on a bridge. Who is allowed to have a network *card* could also send on the other cards of this computer, as Linux does not tie such a socket to one of them. A bridge does not have that.

## How fast it is

Packets go from the guest's memory into the kernel and back without a copy in between, and large ones stay in one piece on the way, so a stream of TCP costs few of them.
`tests/machine/bridge.py x86-64` and `arm64` test both kinds, in namespaces and without root, and say how fast they were.
