// A small game without a screen: SDL2's offscreen driver with OpenGL ES, a timer, sound and a thread.
#include <SDL2/SDL.h>
#include <SDL2/SDL_opengles2.h>
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static SDL_atomic_t ticks, sounds, watched; static int failures; static __thread int mine = 5;
#define CHECK(name, ok) do { int o_ = (ok); printf("%-30s %s\n", name, o_ ? "ok" : "FAILED"); fflush(stdout); failures += !o_; } while (0)
static Uint32 tick(Uint32 ms, void *u) { char *p = malloc(100); p[0] = mine; errno = 0; if (p[0] == 5 && u == &ticks) SDL_AtomicAdd(&ticks, 1); free(p); return ms; }
static void sound(void *u, Uint8 *s, int n) { memset(s, 0, n); if (u == &sounds) SDL_AtomicAdd(&sounds, 1); }
static int thread(void *u) { mine = 9; SDL_Delay(20); return *(int *)u + mine; }
static int watch(void *u, SDL_Event *e) { if (e->type == SDL_USEREVENT) SDL_AtomicAdd(&watched, 1); return 1; }
int main(int n, char **v) {
    if (SDL_Init(SDL_INIT_VIDEO | SDL_INIT_AUDIO | SDL_INIT_TIMER)) { printf("SDL_Init: %s\n", SDL_GetError()); return 1; }
    printf("video %s, sound %s\n", SDL_GetCurrentVideoDriver(), SDL_GetCurrentAudioDriver());
    SDL_AddEventWatch(watch, 0);
    int seven = 7, r; SDL_WaitThread(SDL_CreateThread(thread, "t", &seven), &r);
    CHECK("thread", r == 16 && mine == 5);
    SDL_TimerID id = SDL_AddTimer(5, tick, &ticks);
    SDL_AudioSpec want = { .freq = 48000, .format = AUDIO_S16, .channels = 2, .samples = 512, .callback = sound, .userdata = &sounds }, have;
    SDL_AudioDeviceID dev = SDL_OpenAudioDevice(0, 0, &want, &have, 0); SDL_PauseAudioDevice(dev, 0);
    SDL_GL_SetAttribute(SDL_GL_CONTEXT_PROFILE_MASK, SDL_GL_CONTEXT_PROFILE_ES); SDL_GL_SetAttribute(SDL_GL_CONTEXT_MAJOR_VERSION, 2);
    SDL_Window *w = SDL_CreateWindow("sphyrna", 0, 0, 640, 480, SDL_WINDOW_OPENGL);
    SDL_GLContext c = w ? SDL_GL_CreateContext(w) : 0;
    CHECK("window and context", c != 0);
    if (!c) { puts(SDL_GetError()); return 1; }
    void (*clear)(GLbitfield) = SDL_GL_GetProcAddress("glClear"); void (*color)(float, float, float, float) = SDL_GL_GetProcAddress("glClearColor");
    void (*read)(int, int, int, int, GLenum, GLenum, void *) = SDL_GL_GetProcAddress("glReadPixels"); const char *(*str)(GLenum) = SDL_GL_GetProcAddress("glGetString");
    printf("%s\n", str(GL_RENDERER));
    Uint8 px[4] = { 0 }; int frames = 0, events = 0; Uint32 t = SDL_GetTicks();
    while (SDL_GetTicks() - t < 1000) {
        SDL_Event e = { .type = SDL_USEREVENT }; SDL_PushEvent(&e);
        while (SDL_PollEvent(&e)) events += e.type == SDL_USEREVENT;
        color(1, 0, 0.2f, 1); clear(GL_COLOR_BUFFER_BIT); read(3, 3, 1, 1, GL_RGBA, GL_UNSIGNED_BYTE, px); SDL_GL_SwapWindow(w); frames++;
    }
    SDL_RemoveTimer(id); SDL_CloseAudioDevice(dev);
    printf("%d frames, %d ticks, %d sounds\n", frames, SDL_AtomicGet(&ticks), SDL_AtomicGet(&sounds));
    CHECK("picture", px[0] == 255 && px[1] == 0 && px[2] == 51);
    CHECK("events and watcher", events == frames && SDL_AtomicGet(&watched) == frames);
    CHECK("timer", SDL_AtomicGet(&ticks) > 100); CHECK("sound", SDL_AtomicGet(&sounds) > 50);
    SDL_Quit(); return failures;
}
