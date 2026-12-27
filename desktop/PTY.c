#include "Bridge.h"
#include <fcntl.h>
#include <signal.h>
#include <sys/ioctl.h>
#include <unistd.h>
#include <util.h>

// Prepare everything before fork. The child never enters Swift or Foundation.
int32_t parley_pty(const char *path, const char *cwd, char **args, char **env, int *master) {
    struct winsize size = {.ws_row=30, .ws_col=100};
    int slave;
    if (openpty(master, &slave, NULL, NULL, &size)) return -1;
    fcntl(*master, F_SETFD, FD_CLOEXEC);
    fcntl(slave, F_SETFD, FD_CLOEXEC);
    int limit = getdtablesize();
    pid_t pid = fork();
    if (pid == 0) {
        close(*master);
        sigset_t empty;
        sigemptyset(&empty);
        for (int s=1; s<NSIG; s++) signal(s, SIG_DFL);
        sigprocmask(SIG_SETMASK, &empty, NULL);
        if (setsid()<0 || ioctl(slave, TIOCSCTTY, 0)<0 || chdir(cwd)<0) _exit(126);
        for (int i=0; i<3; i++) if (dup2(slave,i)<0) _exit(126);
        for (int i=3; i<limit; i++) close(i);
        execve(path, args, env);
        _exit(127);
    }
    close(slave);
    if (pid<0) close(*master);
    return pid;
}

#include <spawn.h>

// Separate process group for cancellation. Only the three redirected
// descriptors survive exec. In particular there is no controlling PTY.
int32_t parley_pipes(const char *path, const char *cwd, char **args, char **env, int *input, int *output, int *diagnostics) {
    int in[2], out[2], err[2];
    if (pipe(in)) return -1;
    pid_t pid = -1;
    if (pipe(out)) goto done;
    if (pipe(err)) goto finish;
    posix_spawn_file_actions_t actions;
    posix_spawnattr_t attr;
    if (posix_spawn_file_actions_init(&actions)) goto close_err;
    if (!posix_spawnattr_init(&attr)) {
        sigset_t empty, defaults;
        sigemptyset(&empty);
        sigfillset(&defaults);
        sigdelset(&defaults, SIGKILL);
        sigdelset(&defaults, SIGSTOP);
        if (!posix_spawnattr_setsigmask(&attr, &empty) &&
            !posix_spawnattr_setsigdefault(&attr, &defaults) &&
            fcntl(in[1], F_SETNOSIGPIPE, 1) != -1 &&
            fcntl(in[1], F_SETFL, O_NONBLOCK) != -1 &&
            fcntl(err[0], F_SETFL, O_NONBLOCK) != -1 &&
            fcntl(out[0], F_SETFL, O_NONBLOCK) != -1 &&
            !posix_spawnattr_setflags(&attr, POSIX_SPAWN_CLOEXEC_DEFAULT | POSIX_SPAWN_SETPGROUP |
                POSIX_SPAWN_SETSIGMASK | POSIX_SPAWN_SETSIGDEF) &&
            !posix_spawnattr_setpgroup(&attr, 0) &&
            !posix_spawn_file_actions_addchdir_np(&actions, cwd) &&
            !posix_spawn_file_actions_adddup2(&actions, in[0], STDIN_FILENO) &&
            !posix_spawn_file_actions_adddup2(&actions, out[1], STDOUT_FILENO) &&
            !posix_spawn_file_actions_adddup2(&actions, err[1], STDERR_FILENO)) {
            if (posix_spawn(&pid, path, &actions, &attr, args, env)) pid = -1;
        }
        posix_spawnattr_destroy(&attr);
    }
    posix_spawn_file_actions_destroy(&actions);
close_err:
    close(err[1]);
    if (pid < 0) close(err[0]); else *diagnostics = err[0];
finish:
    close(out[1]);
    if (pid < 0) close(out[0]); else *output = out[0];
done:
    close(in[0]);
    if (pid < 0) close(in[1]); else *input = in[1];
    return pid;
}
