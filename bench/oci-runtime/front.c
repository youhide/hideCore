/* Stands in front of an OCI runtime while it is measured: removes the empty
 * "blockIO" that Docker puts in every container's config.json, which crun takes
 * for a request of the io controller, and becomes the runtime. It is the same
 * for all of them, as hideCore's own wrapper is (ADR 0017).
 * Named front-NAME, it executes NAME beside it. */
#include <libgen.h>
#include <limits.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static void clean(const char *bundle) {
    static const char empty[] = "\"blockIO\":{}";
    char path[PATH_MAX];
    snprintf(path, sizeof path, "%s/config.json", bundle);
    FILE *file = fopen(path, "r+");
    if (!file) return;
    static char text[1 << 20];
    size_t length = fread(text, 1, sizeof text - 1, file);
    char *at = strstr(text, empty);
    if (at) {
        /* Spaces keep the length; the comma before or after goes too. */
        memset(at, ' ', sizeof empty - 1);
        if (at[-1] == ',') at[-1] = ' ';
        else if (at[sizeof empty - 1] == ',') at[sizeof empty - 1] = ' ';
        rewind(file);
        fwrite(text, 1, length, file);
    }
    fclose(file);
}

int main(int argc, char **argv) {
    char self[PATH_MAX], real[PATH_MAX];
    snprintf(self, sizeof self, "%s", argv[0]);
    char *name = strstr(basename(self), "front-");
    if (!name || !strchr(argv[0], '/')) return 125;
    snprintf(self, sizeof self, "%s", argv[0]);
    snprintf(real, sizeof real, "%s/%s", dirname(self), name + strlen("front-"));
    for (int i = 1; i < argc; i++)
        if (!strcmp(argv[i], "create"))
            for (i++; i + 1 < argc; i++)
                if (!strcmp(argv[i], "--bundle")) clean(argv[i + 1]);
    execv(real, argv);
    perror(real);
    return 125;
}
