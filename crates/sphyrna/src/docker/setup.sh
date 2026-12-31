# Runs once, as the first program of a machine whose root is Ubuntu's own read-only image.
# Puts that Ubuntu on the empty disk /dev/vdb, with Docker and the kernel from Ubuntu's archive.
# Everything here is Ubuntu's and unchanged; what sphyrna adds are the few settings below.
export PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8
end() { sync; echo o > /proc/sysrq-trigger; sleep 60; }
say() { echo "SETUP: $*"; }
trap 'say "failed near line $LINENO"; end' ERR
set -eE
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t tmpfs run /run
mount -t tmpfs tmp /tmp
echo 3 > /proc/sys/kernel/printk

say "copying Ubuntu"
mkfs.ext4 -q -E discard -L sphyrna /dev/vdb
R=/run/new
mkdir $R
mount -o discard /dev/vdb $R
cp -ax / $R
for d in proc sys dev; do mount --rbind /$d $R/$d; done
mount -t tmpfs run $R/run
mount -t tmpfs tmp $R/tmp

ip link set lo up
ip link set eth0 up
ip addr add 10.0.2.15/24 dev eth0
ip route add default via 10.0.2.2
mkdir -p $R/run/systemd/resolve
echo "nameserver 10.0.2.3" > $R/run/systemd/resolve/stub-resolv.conf
printf '#!/bin/sh\nexit 101\n' > $R/usr/sbin/policy-rc.d
chmod 755 $R/usr/sbin/policy-rc.d

say "installing Docker"
apt="chroot $R apt-get -q -y -o Dpkg::Use-Pty=0 -o Acquire::Retries=3 -o Acquire::Languages=none"
$apt update
# Not needed in a machine that only runs containers.
$apt purge snapd cloud-init cloud-init-base unattended-upgrades
$apt install --no-install-recommends docker.io linux-image-virtual
$apt clean
rm $R/usr/sbin/policy-rc.d

say "settings"
echo sphyrna > $R/etc/hostname
echo "127.0.0.1 localhost sphyrna" > $R/etc/hosts
echo "/dev/vda / ext4 discard,noatime 0 1" > $R/etc/fstab
rm -f $R/etc/netplan/*
cat > $R/etc/systemd/network/10-sphyrna.network <<X
[Match]
Name=eth0
[Network]
Address=10.0.2.15/24
Gateway=10.0.2.2
DNS=10.0.2.3
LinkLocalAddressing=no
IPv6AcceptRA=no
X
# Docker's own service takes its sockets from systemd. This gives it one more, for the other end of the
# network card only. The device keeps containers with a network of their own out, the address those
# with the network of the machine.
mkdir -p $R/etc/systemd/system/docker.socket.d
cat > $R/etc/systemd/system/docker.socket.d/sphyrna.conf <<X
[Socket]
ListenStream=10.0.2.15:2375
BindToDevice=eth0
FreeBind=yes
IPAddressDeny=any
IPAddressAllow=10.0.2.2
X
cat > $R/etc/systemd/system/sphyrna-off.socket <<X
[Socket]
ListenStream=10.0.2.15:9
BindToDevice=eth0
FreeBind=yes
IPAddressDeny=any
IPAddressAllow=10.0.2.2
Accept=yes
[Install]
WantedBy=sockets.target
X
cat > $R/etc/systemd/system/sphyrna-off@.service <<X
[Service]
ExecStart=/usr/bin/systemctl --no-block poweroff
X
chroot $R systemctl -q enable systemd-networkd systemd-resolved docker.socket docker.service sphyrna-off.socket
# Docker loads its own profile; the many of other programs are of no use here and take long.
chroot $R systemctl -q mask apparmor.service systemd-networkd-wait-online.service apt-daily.timer apt-daily-upgrade.timer \
    e2scrub_all.timer e2scrub_reap.service fstrim.timer man-db.timer motd-news.timer ssh.service ssh.socket getty@tty1.service \
    apport.service keyboard-setup.service console-setup.service netplan-configure.service systemd-logind.service
chroot $R systemd-machine-id-setup > /dev/null

say "saving the kernel"
k=$(ls -v $R/boot/vmlinuz-* | tail -1)
{ printf 'SPHYRNA%-25s' "$(stat -c %s $k)"; cat $k; } > /dev/vdd
chroot $R docker --version
umount -R $R
say "done"
end
