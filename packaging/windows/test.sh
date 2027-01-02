#!/bin/bash
# Installs sphyrna with the installer for Windows, uses it, and uninstalls it: nothing may stay, and the PATH is as it was.
# It changes the PATH of the user, so it only runs in CI or in the container of packaging/windows/Dockerfile.
#
#   packaging/windows/test.sh dist/sphyrna-VERSION-windows-x86_64-setup.exe
set -euo pipefail
setup=$1
version=$(basename "$setup" | cut -d- -f2)
export MSYS2_ARG_CONV_EXCL='*' WINEDEBUG=-all
folder='C:\sphyrna test\with a space'
# The same as this shell calls it. To ask `cmd` about a path with spaces is no good: the two quote in different ways.
if [ -n "${WINEPREFIX:-}" ]; then run() { wine "$@"; }; here="$WINEPREFIX/drive_c/sphyrna test/with a space"
elif [ "${CI:-}" = true ]; then run() { "$@"; }; here=$(cygpath -u "$folder")
else echo "only in CI or in the container"; exit 1; fi
key='HKCU\Environment'
bad() { echo "WRONG: $*"; exit 1; }
# Kind and value of the PATH, as it is in the registry.
path() { { run reg query "$key" /v Path 2>/dev/null || true; } | tr -d '\r' | sed -n 's/^ *Path  *\(REG_[A-Z_]*\) \{0,4\}//;T;p' ; }
kind() { { run reg query "$key" /v Path 2>/dev/null || true; } | tr -d '\r' | sed -n 's/^ *Path  *\(REG_[A-Z_]*\).*/\1/p'; }
install() { run "$setup" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /CURRENTUSER "/DIR=$folder" "$@"; there || bad "nothing was installed"; }
# The uninstaller goes on after it has started a copy of itself, and removes itself and the folder last. Until then nothing may be installed there.
uninstall() { run "$folder\\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES /NORESTART; for _ in $(seq 60); do there || return 0; sleep 0.5; done; bad "the folder is still there"; }
there() { [ -e "$here" ]; }
count() { path | grep -oiF "$folder" | wc -l; }

while IFS='|' read -r k v; do
    if [ "$k" = none ]; then run reg delete "$key" /v Path /f >/dev/null 2>&1 || true; else run reg add "$key" /v Path /t "$k" /d "$v" /f >/dev/null; fi
    before="$(kind)|$(path)"
    install
    [ "$(count)" = 1 ] || bad "the PATH is $(path)"
    case "$(path)" in "$v"*) ;; *) bad "the PATH was $v and is $(path)" ;; esac
    [ "$k" = none ] || [ "$(kind)" = "$k" ] || bad "the PATH was $k and is $(kind)"
    said=$(run "$folder\\sphyrna.exe" --version | tr -d '\r')
    [ "$said" = "sphyrna $version" ] || bad "it says $said"
    install
    [ "$(count)" = 1 ] || bad "twice in the PATH: $(path)"
    uninstall
    [ "$(kind)|$(path)" = "$before" ] || bad "the PATH was $before and is $(kind)|$(path)"
    echo "good: PATH $before"
done <<'L'
REG_EXPAND_SZ|C:\tools;%USERPROFILE%\bin
REG_EXPAND_SZ|C:\tools;%USERPROFILE%\bin;
REG_SZ|C:\only one
none|
L
# Without the task the PATH stays.
before="$(kind)|$(path)"; install /TASKS=; [ "$(kind)|$(path)" = "$before" ] || bad "the PATH changed without being asked"; uninstall
# A PATH that is no text is none that the installer could add something to. It must not take its place.
run reg add "$key" /v Path /t REG_BINARY /d 41004200 /f >/dev/null
before="$(kind)|$(path)"; install; [ "$(kind)|$(path)" = "$before" ] || bad "the PATH was $before and is $(kind)|$(path)"; uninstall
[ "$(kind)|$(path)" = "$before" ] || bad "the PATH was $before and is $(kind)|$(path)"
echo "good: PATH $before"; run reg delete "$key" /v Path /f >/dev/null
# The installer has to know whether the hypervisor is switched on. Wine has nothing like it.
if [ -z "${WINEPREFIX:-}" ]; then
    log='C:\sphyrna-setup.log'; install "/LOG=$log"; uninstall
    said=$(tr -d '\r' <"$(cygpath -u "$log")" | sed -n 's/.*Windows Hypervisor Platform: state //p')
    is=$(powershell -NoProfile -Command "(Get-CimInstance Win32_OptionalFeature -Filter \"Name='HypervisorPlatform'\").InstallState" | tr -d '\r')
    [ -n "$is" ] && [ "$said" = "$is" ] || bad "the platform has the state '$is', and the installer says '$said'"
    echo "good: the Windows Hypervisor Platform has the state $is"
    # The uninstaller switches it off if the installer had switched it on, and only then. This one is an administrator, so nobody is asked. It counts after a restart,
    # which does not come here.
    # Git's bash in CI does not find it by its name alone.
    dism=$(cygpath -u 'C:\Windows\System32\Dism.exe')
    now() { "$dism" /online /get-featureinfo /featurename:HypervisorPlatform | tr -d '\r' | sed -n 's/^State : //p'; }
    before=$(now); own='HKCU\Software\sphyrna'
    if [ "$before" = Enabled ]; then
        install; run reg add "$own" /v SwitchedOnPlatform /t REG_DWORD /d 1 /f >/dev/null; uninstall
        case "$(now)" in Disable*) ;; *) bad "the platform is '$(now)' after the uninstaller" ;; esac
        ! run reg query "$own" >/dev/null 2>&1 || bad "$own is still there"
        "$dism" /online /enable-feature /featurename:HypervisorPlatform /all /norestart >/dev/null || [ $? = 194 ] || bad "it does not switch on again"
        echo "good: the uninstaller switches off what the installer switched on; now '$(now)'"
    else echo "not tested: the platform is '$before' here"; fi
fi
echo "installs and uninstalls"
