"""Files that tests need, checked against the list of sums that is next to them. Needs curl."""
import hashlib, os, subprocess, sys
WORK = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "target/machine")
UBUNTU = "https://cloud-images.ubuntu.com/minimal/releases/resolute/release"

def fetch(base, name, sums):
    """Where the file is, after it was fetched if it was not there."""
    to = os.path.join(WORK, name)
    if os.path.exists(to): return to
    os.makedirs(WORK, exist_ok=True)
    curl = ["curl", "-fsSL", "--retry", "5", "--retry-all-errors"]
    subprocess.run(curl + ["-o", to + ".part", f"{base}/{name}"], check=True)
    sums = subprocess.run(curl + [f"{base}/{sums}"], check=True, capture_output=True, text=True).stdout
    with open(to + ".part", "rb") as f: own = hashlib.file_digest(f, "sha256").hexdigest()
    if not any(line.replace("*", "").split() == [own, name] for line in sums.splitlines()): sys.exit(f"{name} arrived damaged")
    os.rename(to + ".part", to)
    return to

def ubuntu_kernel(kind):
    """That of Ubuntu 26.04 for `amd64` or `arm64`."""
    return fetch(UBUNTU + "/unpacked", f"ubuntu-26.04-minimal-cloudimg-{kind}-vmlinuz-generic", "SHA256SUMS")
