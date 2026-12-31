#!/bin/sh
# All tables. INCLUDE: directories with the headers, if they are not in the usual place.
cd "$(dirname "$0")/.." || exit 1
I=; for d in $INCLUDE; do I="$I -I $d"; done
t() { o=$1; shift; python3 tools/thunks.py $I -o crates/sphyrna-thunk/tables/$o.txt "$@" & }
t gles --match '^gl[A-Z]' -D GL_GLEXT_PROTOTYPES GLES3/gl32.h GLES2/gl2ext.h
t egl --match '^egl[A-Z]' -D EGL_EGLEXT_PROTOTYPES EGL/egl.h EGL/eglext.h
t gl --match '^gl[A-Z]' -D GL_GLEXT_PROTOTYPES GL/gl.h GL/glext.h GL/glx.h GL/glxext.h
t vulkan --match '^vk[A-Z]' -D VK_USE_PLATFORM_XLIB_KHR -D VK_USE_PLATFORM_XCB_KHR -D VK_USE_PLATFORM_WAYLAND_KHR vulkan/vulkan.h
t x11 --match '^_?X' X11/Xlib.h X11/Xutil.h X11/Xresource.h X11/XKBlib.h X11/Xatom.h X11/Xlib-xcb.h X11/Xlibint.h
t sdl2 --match '^SDL_' --pair SDL_GUID,SDL_GameControllerButtonBind SDL2/SDL.h SDL2/SDL_vulkan.h SDL2/SDL_syswm.h
# C says all of these: one or two numbers, and the result, are of the same type.
{
    echo "# Made by tools/make-tables.sh"
    for f in sin cos tan asin acos atan sinh cosh tanh exp exp2 expm1 log log2 log10 log1p cbrt erf erfc; do echo "$f d:d"; echo "${f}f f:f"; done
    for f in atan2 pow hypot; do echo "$f d:dd"; echo "${f}f f:ff"; done
} | sort > crates/sphyrna-thunk/tables/m.txt
wait
