#!/bin/bash
# Builds a signed rpm repository, for dnf and zypper, from .rpm files. The workflow "Page" publishes it with the website.
#
#   packaging/rpm/repo.sh FOLDER FILE.rpm...
#
# FOLDER is replaced. Needs createrepo_c, rpmsign (rpm), and gpg with one secret key without a passphrase, or its fingerprint in
# GPG_KEY_ID. The key must be RSA: rpm before 4.16 knows no EdDSA.
#
#   packages/sphyrna-VERSION-1.ARCH.rpm      signed
#   repodata/                                repomd.xml{,.asc,.key} and what it lists, for both architectures
#   sphyrna.repo                             for /etc/yum.repos.d
#   sphyrna.asc                              the public key
#   index.html                               how to use it
set -euo pipefail

out=${1:?usage: packaging/rpm/repo.sh FOLDER FILE.rpm...}
shift
[ $# -gt 0 ] || { echo "no .rpm files"; exit 1; }
url=${RPM_REPO_URL:-https://andpushkin.github.io/sphyrna/rpm}
key=$(gpg --batch --with-colons --list-secret-keys ${GPG_KEY_ID:-} | awk -F: '$1 == "fpr" { print $10; exit }')
[ -n "$key" ] || { echo "gpg has no secret key to sign with"; exit 1; }

rm -rf "$out"
mkdir -p "$out/packages"
cp "$@" "$out/packages/"
cd "$out"
gpg --batch --armor --export "$key" >sphyrna.asc
# Ubuntu's rpm looks for a gpg2, which Ubuntu does not have.
rpmsign --addsign --define "__gpg $(command -v gpg)" --define "_gpg_name $key" \
    --define "_gpg_sign_cmd_extra_args --batch --pinentry-mode loopback" packages/*.rpm
# A wrong signature should be noticed here, not by those who install it.
db=$(mktemp -d); trap 'rm -rf "$db"' EXIT
rpm --dbpath "$db" --import sphyrna.asc
rpm --dbpath "$db" --checksig packages/*.rpm

createrepo_c --quiet --general-compress-type=gz .
gpg --batch --yes --local-user "$key" --armor --detach-sign -o repodata/repomd.xml.asc repodata/repomd.xml
cp sphyrna.asc repodata/repomd.xml.key

cat >sphyrna.repo <<Y
[sphyrna]
name=sphyrna
baseurl=$url
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=$url/sphyrna.asc
Y
version=$(for f in packages/*.rpm; do rpm -qp --qf '%{VERSION}\n' "$f" 2>/dev/null; done | sort -V | tail -n 1)
# Releases up to 0.5.0 have no window program.
gui=; ! ls packages/sphyrna-gui-* >/dev/null 2>&1 || gui="<p>For a desktop there is also <code>sphyrna-gui</code>, which shows the machines in windows.</p>
"
cat >index.html <<Y
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width">
<title>sphyrna rpm repository</title>
<style>:root{color-scheme:light dark}body{font:17px/1.55 system-ui,sans-serif;max-width:52rem;margin:2rem auto;padding:0 20px}pre{background:#8883;padding:1rem;overflow-x:auto}code{overflow-wrap:anywhere}</style>
<h1>sphyrna rpm repository</h1>
<p>For Fedora, RHEL 8 and later and what is compatible, and openSUSE, on x86-64 and arm64. It has version $version.</p>
<p>Fedora, RHEL:</p>
<pre>sudo curl -fsSL -o /etc/yum.repos.d/sphyrna.repo $url/sphyrna.repo
sudo dnf install sphyrna</pre>
<p>openSUSE:</p>
<pre>sudo zypper addrepo $url/sphyrna.repo
sudo zypper refresh
sudo zypper install sphyrna</pre>
$gui<p>Fingerprint of the signing key: <code>$key</code></p>
<p><a href="${url%/rpm}/">About sphyrna</a></p>
Y
echo "sphyrna $version in $(ls packages | wc -l) packages, signed with $key"
