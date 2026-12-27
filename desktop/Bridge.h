#include <stdint.h>
char *parley_read(const char *query);
void parley_release(char *result);
int32_t parley_pty(const char *path, const char *cwd, char **args, char **env, int *master);
int32_t parley_pipes(const char *path, const char *cwd, char **args, char **env, int *input, int *output, int *diagnostics);
char *parley_policy(const char *query);
// Keeps the runner slot reserved until the caller closes this descriptor.
int32_t parley_idle(int32_t require_database);
