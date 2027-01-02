# Inno Setup, which makes the installer for Windows, and Wine, which runs it on Linux. For packaging/windows/build.sh.
FROM ubuntu:26.04
RUN apt-get update -q \
 && apt-get install -qy --no-install-recommends ca-certificates curl wine wine64 xauth xvfb \
 && rm -rf /var/lib/apt/lists/*
ENV WINEPREFIX=/opt/wine WINEDEBUG=-all WINEDLLOVERRIDES=mscoree,mshtml= INNO=7.1.1
# The sum is that of the release on GitHub, which https://jrsoftware.org/isdl.php links to.
RUN curl -fsSL --retry 5 --retry-all-errors -o /tmp/inno.exe "https://github.com/jrsoftware/issrc/releases/download/is-$(echo $INNO | tr . _)/innosetup-$INNO-x64.exe" \
 && echo "8a5a6711c3766a6e5fb74f280ba0e3551e719ce94538d901fdbd1f8f9920b3f0  /tmp/inno.exe" | sha256sum -c \
 && xvfb-run -a sh -c 'wineboot -i && timeout 300 wine /tmp/inno.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /ALLUSERS /DIR=C:\\inno && /usr/lib/$(uname -m)-linux-gnu/wine/wineserver -w' \
 && test -f /opt/wine/drive_c/inno/ISCC.exe && rm /tmp/inno.exe && chmod -R a+rwX /opt/wine
