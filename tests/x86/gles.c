// EGL without a window, and OpenGL ES 2: many small draws, a callback, and the picture's checksum.
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GLES2/gl2.h>
#include <GLES2/gl2ext.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
static double now(void) { struct timespec t; clock_gettime(CLOCK_MONOTONIC, &t); return t.tv_sec + t.tv_nsec / 1e9; }
static int said;
static void GL_APIENTRY said_something(GLenum s, GLenum t, GLuint id, GLenum v, GLsizei n, const GLchar *m, const void *u) {
    if (id == 77) said = n == 5 && !memcmp(m, "hello", 5) && u == &said;
}
static GLuint shader(GLenum k, const char *s) {
    GLuint h = glCreateShader(k); GLint ok; glShaderSource(h, 1, &s, 0); glCompileShader(h); glGetShaderiv(h, GL_COMPILE_STATUS, &ok);
    if (!ok) { char l[999]; glGetShaderInfoLog(h, 999, 0, l); puts(l); exit(1); }
    return h;
}
int main(int n, char **v) {
    int frames = n > 1 ? atoi(v[1]) : 200, draws = n > 2 ? atoi(v[2]) : 2000;
    PFNEGLGETPLATFORMDISPLAYEXTPROC get = (void *)eglGetProcAddress("eglGetPlatformDisplayEXT");
    EGLDisplay d = get(EGL_PLATFORM_SURFACELESS_MESA, EGL_DEFAULT_DISPLAY, 0);
    if (!eglInitialize(d, 0, 0)) { printf("no EGL: %x\n", eglGetError()); return 1; }
    eglBindAPI(EGL_OPENGL_ES_API);
    EGLint ca[] = { EGL_RENDERABLE_TYPE, EGL_OPENGL_ES2_BIT, EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_NONE }, count;
    EGLConfig c; eglChooseConfig(d, ca, &c, 1, &count);
    EGLint xa[] = { EGL_CONTEXT_CLIENT_VERSION, 2, EGL_CONTEXT_OPENGL_DEBUG, EGL_TRUE, EGL_NONE };
    EGLContext x = eglCreateContext(d, c, 0, xa);
    if (!eglMakeCurrent(d, 0, 0, x)) { printf("no context: %x\n", eglGetError()); return 1; }
    printf("%s, %s\n", glGetString(GL_RENDERER), glGetString(GL_VERSION));

    PFNGLDEBUGMESSAGECALLBACKKHRPROC callback = (void *)eglGetProcAddress("glDebugMessageCallbackKHR");
    PFNGLDEBUGMESSAGEINSERTKHRPROC insert = (void *)eglGetProcAddress("glDebugMessageInsertKHR");
    glEnable(GL_DEBUG_OUTPUT_KHR); glEnable(GL_DEBUG_OUTPUT_SYNCHRONOUS_KHR);
    callback(said_something, &said);
    insert(GL_DEBUG_SOURCE_APPLICATION_KHR, GL_DEBUG_TYPE_MARKER_KHR, 77, GL_DEBUG_SEVERITY_NOTIFICATION_KHR, 5, "hello");
    callback(0, 0); glDisable(GL_DEBUG_OUTPUT_KHR);
    printf("callback %s\n", said ? "ok" : "FAILED");

    GLuint t, f; glGenTextures(1, &t); glBindTexture(GL_TEXTURE_2D, t);
    glTexImage2D(GL_TEXTURE_2D, 0, GL_RGBA, 256, 256, 0, GL_RGBA, GL_UNSIGNED_BYTE, 0); // nine arguments
    glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_NEAREST);
    glGenFramebuffers(1, &f); glBindFramebuffer(GL_FRAMEBUFFER, f);
    glFramebufferTexture2D(GL_FRAMEBUFFER, GL_COLOR_ATTACHMENT0, GL_TEXTURE_2D, t, 0);
    GLuint p = glCreateProgram();
    glAttachShader(p, shader(GL_VERTEX_SHADER, "attribute vec2 a; uniform vec4 o; void main() { gl_Position = vec4(a * o.z + o.xy, 0.0, 1.0); }"));
    glAttachShader(p, shader(GL_FRAGMENT_SHADER, "precision mediump float; uniform vec4 c; void main() { gl_FragColor = c; }"));
    glBindAttribLocation(p, 0, "a"); glLinkProgram(p); glUseProgram(p);
    GLint o = glGetUniformLocation(p, "o"), col = glGetUniformLocation(p, "c");
    static const float tri[] = { -1, -1, 1, -1, 0, 1 };
    GLuint b; glGenBuffers(1, &b); glBindBuffer(GL_ARRAY_BUFFER, b); glBufferData(GL_ARRAY_BUFFER, sizeof tri, tri, GL_STATIC_DRAW);
    glEnableVertexAttribArray(0); glVertexAttribPointer(0, 2, GL_FLOAT, 0, 0, 0);
    glViewport(0, 0, 256, 256);
    double at = now();
    for (int k = 0; k < frames; k++) {
        glClearColor(0.25f, 0.5f, 0, 1); glClear(GL_COLOR_BUFFER_BIT);
        for (int j = 0; j < draws; j++) {
            float w = j * 0.01f + k;
            glUniform4f(o, sinf(w) * 0.8f, cosf(w * 1.3f) * 0.8f, 0.02f, 0);
            glUniform4f(col, (j & 7) / 7.0f, (j >> 3 & 7) / 7.0f, 0.5f, 1);
            glDrawArrays(GL_TRIANGLES, 0, 3);
        }
        glFlush();
    }
    glFinish();
    at = now() - at;
    static uint8_t px[256 * 256 * 4]; glReadPixels(0, 0, 256, 256, GL_RGBA, GL_UNSIGNED_BYTE, px);
    uint32_t h = 2166136261u; for (int k = 0; k < sizeof px; k++) h = (h ^ px[k]) * 16777619;
    printf("picture %08x, error %x, %.0f draws/s\n", h, glGetError(), frames * draws / at);
    return !said;
}
