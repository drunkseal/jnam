/*
 * jnam-nam - small JACK host for the Neural Amp Modeler LV2 plugin.
 *
 * Holds two plugin instances. Only the active instance runs in the JACK
 * process callback. A worker thread loads a new model into the spare
 * instance without blocking audio; when ready the active pointer swaps at
 * a block boundary. Switching back to the previous model is instant because
 * both models stay loaded in memory.
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <math.h>
#include <poll.h>
#include <pthread.h>
#include <semaphore.h>
#include <signal.h>
#include <stdarg.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#include <lv2/core/lv2.h>
#include <lv2/atom/atom.h>
#include <lv2/atom/forge.h>
#include <lv2/buf-size/buf-size.h>
#include <lv2/log/log.h>
#include <lv2/options/options.h>
#include <lv2/patch/patch.h>
#include <lv2/urid/urid.h>
#include <lv2/units/units.h>
#include <lv2/worker/worker.h>

#include <jack/jack.h>
#include <jack/ringbuffer.h>

#define PLUGIN_URI "http://github.com/mikeoliphant/neural-amp-modeler-lv2"
#define MODEL_URI PLUGIN_URI "#model"
#define MODEL_PATH_MAX 1024
#define PATH_MAX_LEN 2048
#define CTRL_BUF_SIZE 8192
#define NOTIFY_BUF_SIZE 8192
#define SCRATCH_FRAMES 8192
#define WORK_DATA_MAX 2048
#define WORK_SLOTS 16
#define STATUS_SLOTS 4
#define MODEL_REQ_SLOTS 8
#define MAX_URIDS 512

typedef struct Host Host;

typedef struct {
    uint32_t inst;
    uint32_t size;
    unsigned char data[WORK_DATA_MAX];
} WorkSlot;

typedef struct {
    char path[PATH_MAX_LEN];
} ModelReq;

typedef struct {
    int32_t active_slot;
    uint32_t generation;
    char path[2][PATH_MAX_LEN];
} StatusSlot;

typedef struct Instance {
    Host *host;
    int index;
    LV2_Handle handle;
    const LV2_Descriptor *desc;
    const LV2_Worker_Interface *worker;
    LV2_Worker_Schedule schedule;
    unsigned char control_mem[CTRL_BUF_SIZE] __attribute__((aligned(8)));
    unsigned char notify_mem[NOTIFY_BUF_SIZE] __attribute__((aligned(8)));
    float input_level;
    float output_level;
    float quality_scale;
    char loaded_path[PATH_MAX_LEN];
    bool has_model;
    bool loading;
    char loading_path[PATH_MAX_LEN];
    bool patch_pending;
    char patch_path[PATH_MAX_LEN];
} Instance;

struct Host {
    jack_client_t *client;
    jack_port_t *in_port;
    jack_port_t *out_port;
    Instance inst[2];
    int active_slot;
    bool desired_set;
    char desired_path[PATH_MAX_LEN];
    uint32_t status_generation;

    jack_ringbuffer_t *work_ring;   /* audio -> worker */
    jack_ringbuffer_t *resp_ring;   /* worker -> audio */
    jack_ringbuffer_t *req_ring;    /* main -> audio */
    jack_ringbuffer_t *status_ring; /* audio -> main */
    sem_t work_sem;
    volatile sig_atomic_t running;

    float scratch_in[SCRATCH_FRAMES];
    float scratch_out[SCRATCH_FRAMES];

    void *plugin_dl;
    int32_t max_block;
    LV2_URID_Map urid_map;
    LV2_Log_Log log;
    LV2_Options_Option options[2];
    LV2_Atom_Forge forge_template;

    LV2_URID urid_atom_Sequence;
    LV2_URID urid_atom_Int;
    LV2_URID urid_patch_Set;
    LV2_URID urid_patch_property;
    LV2_URID urid_patch_value;
    LV2_URID urid_model_Path;
};

typedef struct {
    pthread_mutex_t lock;
    char *uris[MAX_URIDS];
    LV2_URID count;
} UridTable;

static UridTable g_urid_table = { .lock = PTHREAD_MUTEX_INITIALIZER, .count = 0 };

static LV2_URID urid_map_fn(LV2_URID_Map_Handle handle, const char *uri) {
    (void)handle;
    if (!uri) return 0;
    pthread_mutex_lock(&g_urid_table.lock);
    for (LV2_URID i = 1; i <= g_urid_table.count; ++i) {
        if (strcmp(g_urid_table.uris[i - 1], uri) == 0) {
            pthread_mutex_unlock(&g_urid_table.lock);
            return i;
        }
    }
    if (g_urid_table.count >= MAX_URIDS) {
        pthread_mutex_unlock(&g_urid_table.lock);
        return 0;
    }
    char *copy = strdup(uri);
    if (!copy) {
        pthread_mutex_unlock(&g_urid_table.lock);
        return 0;
    }
    g_urid_table.uris[g_urid_table.count] = copy;
    g_urid_table.count++;
    LV2_URID id = g_urid_table.count;
    pthread_mutex_unlock(&g_urid_table.lock);
    return id;
}

static int log_vprintf_fn(LV2_Log_Handle handle, LV2_URID type,
                          const char *fmt, va_list ap) {
    (void)handle;
    (void)type;
    char buf[1024];
    vsnprintf(buf, sizeof(buf), fmt, ap);
    fputs("[nam-plugin] ", stderr);
    fputs(buf, stderr);
    if (strchr(buf, '\n') == NULL) fputc('\n', stderr);
    return 0;
}

static int log_printf_fn(LV2_Log_Handle handle, LV2_URID type, const char *fmt, ...) {
    va_list ap;
    va_start(ap, fmt);
    int r = log_vprintf_fn(handle, type, fmt, ap);
    va_end(ap);
    return r;
}

static void copy_path(char *dst, const char *src, size_t size) {
    size_t n = strnlen(src, size - 1);
    memcpy(dst, src, n);
    dst[n] = '\0';
}

static void canonicalize_path(const char *in, char *out, size_t out_size) {
    char resolved[PATH_MAX];
    if (realpath(in, resolved) != NULL) {
        copy_path(out, resolved, out_size);
    } else {
        copy_path(out, in, out_size);
    }
}

static void push_status(Host *h) {
    if (!h->status_ring) return;
    StatusSlot s;
    memset(&s, 0, sizeof(s));
    s.active_slot = h->active_slot;
    s.generation = ++h->status_generation;
    for (int i = 0; i < 2; ++i) {
        copy_path(s.path[i], h->inst[i].loaded_path, PATH_MAX_LEN);
    }
    if (jack_ringbuffer_write_space(h->status_ring) >= sizeof(s)) {
        jack_ringbuffer_write(h->status_ring, (const char *)&s, sizeof(s));
    }
}

static LV2_Worker_Status schedule_work_fn(LV2_Worker_Schedule_Handle handle,
                                          uint32_t size, const void *data) {
    Instance *inst = (Instance *)handle;
    Host *h = inst->host;
    if (!h || !h->work_ring || size > WORK_DATA_MAX) return LV2_WORKER_ERR_UNKNOWN;
    WorkSlot slot;
    memset(&slot, 0, sizeof(slot));
    slot.inst = (uint32_t)inst->index;
    slot.size = size;
    if (size > 0 && data) memcpy(slot.data, data, size);
    if (jack_ringbuffer_write_space(h->work_ring) < sizeof(slot)) {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    if (jack_ringbuffer_write(h->work_ring, (const char *)&slot, sizeof(slot)) != sizeof(slot)) {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    sem_post(&h->work_sem);
    return LV2_WORKER_SUCCESS;
}

static LV2_Worker_Status respond_fn(LV2_Worker_Respond_Handle handle,
                                    uint32_t size, const void *data) {
    Instance *inst = (Instance *)handle;
    Host *h = inst ? inst->host : NULL;
    if (!h || !h->resp_ring || size > WORK_DATA_MAX) return LV2_WORKER_ERR_UNKNOWN;
    WorkSlot slot;
    memset(&slot, 0, sizeof(slot));
    slot.inst = (uint32_t)inst->index;
    slot.size = size;
    if (size > 0 && data) memcpy(slot.data, data, size);
    if (jack_ringbuffer_write_space(h->resp_ring) < sizeof(slot)) {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    if (jack_ringbuffer_write(h->resp_ring, (const char *)&slot, sizeof(slot)) != sizeof(slot)) {
        return LV2_WORKER_ERR_UNKNOWN;
    }
    return LV2_WORKER_SUCCESS;
}

static void *worker_main(void *arg) {
    Host *h = (Host *)arg;
    while (1) {
        sem_wait(&h->work_sem);
        while (jack_ringbuffer_read_space(h->work_ring) >= sizeof(WorkSlot)) {
            WorkSlot slot;
            if (jack_ringbuffer_read(h->work_ring, (char *)&slot, sizeof(slot)) != sizeof(slot)) {
                break;
            }
            if (slot.inst >= 2) continue;
            Instance *inst = &h->inst[slot.inst];
            if (inst->worker && inst->worker->work) {
                inst->worker->work(inst->handle, respond_fn, (LV2_Worker_Respond_Handle)inst,
                                   slot.size, slot.data);
            }
        }
        if (!h->running) {
            if (jack_ringbuffer_read_space(h->work_ring) < sizeof(WorkSlot)) break;
        }
    }
    return NULL;
}

static void reset_notify_buffer(Host *h, Instance *inst) {
    LV2_Atom_Sequence *seq = (LV2_Atom_Sequence *)inst->notify_mem;
    seq->atom.type = h->urid_atom_Sequence;
    seq->atom.size = NOTIFY_BUF_SIZE;
}

static void build_empty_control(Host *h, Instance *inst) {
    LV2_Atom_Forge forge = h->forge_template;
    lv2_atom_forge_set_buffer(&forge, inst->control_mem, CTRL_BUF_SIZE);
    LV2_Atom_Forge_Frame seq;
    lv2_atom_forge_sequence_head(&forge, &seq, 0);
    lv2_atom_forge_pop(&forge, &seq);
}

static bool build_patch_control(Host *h, Instance *inst, const char *path) {
    size_t len = strlen(path);
    if (len == 0 || len >= MODEL_PATH_MAX) return false;
    LV2_Atom_Forge forge = h->forge_template;
    lv2_atom_forge_set_buffer(&forge, inst->control_mem, CTRL_BUF_SIZE);
    LV2_Atom_Forge_Frame seq;
    if (!lv2_atom_forge_sequence_head(&forge, &seq, 0)) return false;
    lv2_atom_forge_frame_time(&forge, 0);
    LV2_Atom_Forge_Frame obj;
    if (!lv2_atom_forge_object(&forge, &obj, 0, h->urid_patch_Set)) {
        lv2_atom_forge_pop(&forge, &seq);
        return false;
    }
    lv2_atom_forge_key(&forge, h->urid_patch_property);
    lv2_atom_forge_urid(&forge, h->urid_model_Path);
    lv2_atom_forge_key(&forge, h->urid_patch_value);
    lv2_atom_forge_path(&forge, path, (uint32_t)len + 1);
    lv2_atom_forge_pop(&forge, &obj);
    lv2_atom_forge_pop(&forge, &seq);
    return true;
}

static void connect_fixed_ports(Host *h, Instance *inst) {
    const LV2_Descriptor *d = inst->desc;
    d->connect_port(inst->handle, 0, inst->control_mem);
    d->connect_port(inst->handle, 1, inst->notify_mem);
    d->connect_port(inst->handle, 2, h->scratch_in);
    d->connect_port(inst->handle, 3, h->scratch_out);
    d->connect_port(inst->handle, 4, &inst->input_level);
    d->connect_port(inst->handle, 5, &inst->output_level);
    d->connect_port(inst->handle, 6, &inst->quality_scale);
}

static void trigger_load_in_audio(Host *h, Instance *inst, jack_nframes_t nframes,
                                  bool use_scratch) {
    if (inst->loading || !inst->patch_pending) return;
    if (!build_patch_control(h, inst, inst->patch_path)) {
        inst->patch_pending = false;
        return;
    }
    reset_notify_buffer(h, inst);
    if (use_scratch) {
        for (jack_nframes_t i = 0; i < nframes && i < SCRATCH_FRAMES; ++i) {
            h->scratch_in[i] = 0.0f;
        }
        inst->desc->connect_port(inst->handle, 2, h->scratch_in);
        inst->desc->connect_port(inst->handle, 3, h->scratch_out);
    }
    inst->desc->run(inst->handle, nframes);
    copy_path(inst->loading_path, inst->patch_path, PATH_MAX_LEN);
    inst->loading = true;
    inst->patch_pending = false;
    if (inst->worker && inst->worker->end_run) {
        inst->worker->end_run(inst->handle);
    }
}

static int jack_process_cb(jack_nframes_t nframes, void *arg) {
    Host *h = (Host *)arg;
    if (nframes > SCRATCH_FRAMES) nframes = SCRATCH_FRAMES;
    float *in = (float *)jack_port_get_buffer(h->in_port, nframes);
    float *out = (float *)jack_port_get_buffer(h->out_port, nframes);

    /* Requests from the control thread. */
    ModelReq req;
    while (jack_ringbuffer_read_space(h->req_ring) >= sizeof(req)) {
        if (jack_ringbuffer_read(h->req_ring, (char *)&req, sizeof(req)) != sizeof(req)) break;
        req.path[PATH_MAX_LEN - 1] = '\0';
        copy_path(h->desired_path, req.path, sizeof(h->desired_path));
        h->desired_set = true;
    }

    /* Responses from the model loader thread. */
    WorkSlot slot;
    while (jack_ringbuffer_read_space(h->resp_ring) >= sizeof(slot)) {
        if (jack_ringbuffer_read(h->resp_ring, (char *)&slot, sizeof(slot)) != sizeof(slot)) break;
        if (slot.inst >= 2) continue;
        Instance *inst = &h->inst[slot.inst];
        if (inst->worker && inst->worker->work_response) {
            inst->worker->work_response(inst->handle, slot.size, slot.data);
        }
        inst->loading = false;
        const char *resp_path = (slot.size > 4) ? ((const char *)slot.data + 4) : "";
        if (resp_path[0] != '\0') {
            inst->has_model = true;
            copy_path(inst->loaded_path, resp_path, MODEL_PATH_MAX);
        } else {
            inst->has_model = false;
            inst->loaded_path[0] = '\0';
        }
        if (inst->worker && inst->worker->end_run) {
            inst->worker->end_run(inst->handle);
        }
    }

    /* Decide whether to swap or start loading the requested model. */
    if (h->desired_set) {
        int a = h->active_slot;
        Instance *act = &h->inst[a];
        Instance *stb = &h->inst[1 - a];
        bool active_match = act->has_model && strcmp(act->loaded_path, h->desired_path) == 0;
        if (!active_match) {
            if (stb->has_model && !stb->loading &&
                strcmp(stb->loaded_path, h->desired_path) == 0) {
                h->active_slot = 1 - a;
                push_status(h);
            } else if (!stb->loading) {
                if (!stb->patch_pending || strcmp(stb->patch_path, h->desired_path) != 0) {
                    copy_path(stb->patch_path, h->desired_path, PATH_MAX_LEN);
                    stb->patch_pending = true;
                }
            }
        }
    }

    /* Load the target into the spare instance, if one is pending. */
    int s = 1 - h->active_slot;
    Instance *stb = &h->inst[s];
    if (stb->patch_pending && !stb->loading) {
        trigger_load_in_audio(h, stb, nframes, true);
    }

    /* Run only the active instance. */
    Instance *act = &h->inst[h->active_slot];
    reset_notify_buffer(h, act);
    bool active_loading_now = false;
    if (act->patch_pending && !act->loading) {
        if (build_patch_control(h, act, act->patch_path)) {
            copy_path(act->loading_path, act->patch_path, PATH_MAX_LEN);
            act->loading = true;
            act->patch_pending = false;
            active_loading_now = true;
        } else {
            act->patch_pending = false;
            build_empty_control(h, act);
        }
    } else {
        build_empty_control(h, act);
    }
    act->desc->connect_port(act->handle, 2, in);
    act->desc->connect_port(act->handle, 3, out);
    act->desc->run(act->handle, nframes);
    if (active_loading_now && act->worker && act->worker->end_run) {
        act->worker->end_run(act->handle);
    }

    return 0;
}

static void *open_plugin_descriptor(const char *path, void **dl_handle) {
    void *dl = dlopen(path, RTLD_NOW | RTLD_LOCAL);
    if (!dl) {
        fprintf(stderr, "[jnam-nam] Cannot load plugin %s: %s\n", path, dlerror());
        return NULL;
    }
    const LV2_Descriptor *(*entry)(uint32_t) =
        (const LV2_Descriptor *(*)(uint32_t))dlsym(dl, "lv2_descriptor");
    if (!entry) {
        fprintf(stderr, "[jnam-nam] Missing lv2_descriptor in %s\n", path);
        dlclose(dl);
        return NULL;
    }
    const LV2_Descriptor *desc = entry(0);
    if (!desc) {
        fprintf(stderr, "[jnam-nam] Plugin descriptor 0 is null in %s\n", path);
        dlclose(dl);
        return NULL;
    }
    *dl_handle = dl;
    return (void *)desc;
}

static const char *find_plugin_path(void) {
    const char *env = getenv("JNAM_NAM_PLUGIN");
    if (env && access(env, R_OK) == 0) return env;
    static const char *candidates[] = {
        "/home/ilia/.lv2/neural_amp_modeler.lv2/neural_amp_modeler.so",
        "/usr/lib/lv2/neural_amp_modeler.lv2/neural_amp_modeler.so",
        "/usr/local/lib/lv2/neural_amp_modeler.lv2/neural_amp_modeler.so",
        "/usr/lib/aarch64-linux-gnu/lv2/neural_amp_modeler.lv2/neural_amp_modeler.so",
        NULL
    };
    for (int i = 0; candidates[i]; ++i) {
        if (access(candidates[i], R_OK) == 0) return candidates[i];
    }
    const char *home = getenv("HOME");
    if (home) {
        static char buf[PATH_MAX];
        snprintf(buf, sizeof(buf), "%s/.lv2/neural_amp_modeler.lv2/neural_amp_modeler.so", home);
        if (access(buf, R_OK) == 0) return buf;
    }
    return NULL;
}

static bool write_status_file(const char *status_file, const char *model_path) {
    char tmp[PATH_MAX_LEN + 32];
    snprintf(tmp, sizeof(tmp), "%s.tmp.%d", status_file, (int)getpid());
    FILE *f = fopen(tmp, "w");
    if (!f) return false;
    fprintf(f, "%s\n", model_path);
    if (fclose(f) != 0) {
        unlink(tmp);
        return false;
    }
    if (rename(tmp, status_file) != 0) {
        unlink(tmp);
        return false;
    }
    return true;
}

static void handle_command(Host *h, char *line) {
    while (*line == ' ' || *line == '\t' || *line == '\r' || *line == '\n') line++;
    size_t len = strlen(line);
    while (len > 0 && (line[len - 1] == ' ' || line[len - 1] == '\t' ||
                       line[len - 1] == '\r' || line[len - 1] == '\n')) {
        line[--len] = '\0';
    }
    if (len == 0) return;

    if (strncmp(line, "model", 5) == 0 &&
        (line[5] == ' ' || line[5] == '\t' || line[5] == '=')) {
        char *p = line + 5;
        while (*p == ' ' || *p == '\t' || *p == '=') p++;
        if (*p == '"') {
            p++;
            char *endq = strrchr(p, '"');
            if (endq) *endq = '\0';
        }
        if (*p == '\0' || strlen(p) >= MODEL_PATH_MAX) {
            fprintf(stderr, "[jnam-nam] Invalid model path\n");
            return;
        }
        if (access(p, R_OK) != 0) {
            fprintf(stderr, "[jnam-nam] Model file not readable: %s\n", p);
            return;
        }
        ModelReq req;
        memset(&req, 0, sizeof(req));
        char canon[PATH_MAX];
        if (realpath(p, canon) == NULL) {
            fprintf(stderr, "[jnam-nam] Cannot resolve model path: %s\n", p);
            return;
        }
        copy_path(req.path, canon, PATH_MAX_LEN);
        if (jack_ringbuffer_write_space(h->req_ring) >= sizeof(req)) {
            jack_ringbuffer_write(h->req_ring, (const char *)&req, sizeof(req));
        } else {
            fprintf(stderr, "[jnam-nam] Model request queue full\n");
        }
        return;
    }

    char *eq = strchr(line, '=');
    if (!eq) return;
    *eq = '\0';
    char *key = line;
    char *val = eq + 1;
    size_t klen = strlen(key);
    while (klen > 0 && (key[klen - 1] == ' ' || key[klen - 1] == '\t')) key[--klen] = '\0';
    while (*val == ' ' || *val == '\t') val++;
    char *end = NULL;
    float f = strtof(val, &end);
    if (end == val) return;

    if (strcmp(key, "input_level") == 0) {
        for (int i = 0; i < 2; ++i) h->inst[i].input_level = f;
    } else if (strcmp(key, "output_level") == 0) {
        for (int i = 0; i < 2; ++i) h->inst[i].output_level = f;
    } else if (strcmp(key, "quality_scale") == 0) {
        for (int i = 0; i < 2; ++i) h->inst[i].quality_scale = f;
    }
}

static volatile sig_atomic_t g_stop_requested = 0;

static void signal_handler(int sig) {
    (void)sig;
    g_stop_requested = 1;
}

int main(int argc, char **argv) {
    setvbuf(stderr, NULL, _IOLBF, 0);
    if (argc < 3) {
        fprintf(stderr, "Usage: %s <plugin.so> <initial_model.nam> <status_file> [jack_client_name]\n", argv[0]);
        return 2;
    }
    const char *plugin_arg = argv[1];
    const char *model_arg = argv[2];
    const char *status_file = (argc >= 4) ? argv[3] : NULL;
    const char *client_name = (argc >= 5 && argv[4][0]) ? argv[4] : "nam";

    const char *plugin_path = (plugin_arg[0] == '-' && plugin_arg[1] == '\0') ? find_plugin_path() : plugin_arg;
    if (!plugin_path) plugin_path = find_plugin_path();
    if (!plugin_path) {
        fprintf(stderr, "[jnam-nam] NAM plugin not found\n");
        return 1;
    }
    if (access(model_arg, R_OK) != 0) {
        fprintf(stderr, "[jnam-nam] Initial model not readable: %s\n", model_arg);
        return 1;
    }

    Host *h = calloc(1, sizeof(Host));
    if (!h) return 1;
    h->running = 1;
    h->desired_set = true;
    canonicalize_path(model_arg, h->desired_path, sizeof(h->desired_path));
    sem_init(&h->work_sem, 0, 0);
    h->work_ring = jack_ringbuffer_create(sizeof(WorkSlot) * WORK_SLOTS);
    h->resp_ring = jack_ringbuffer_create(sizeof(WorkSlot) * WORK_SLOTS);
    h->req_ring = jack_ringbuffer_create(sizeof(ModelReq) * MODEL_REQ_SLOTS);
    h->status_ring = jack_ringbuffer_create(sizeof(StatusSlot) * STATUS_SLOTS);
    if (!h->work_ring || !h->resp_ring || !h->req_ring || !h->status_ring) {
        fprintf(stderr, "[jnam-nam] Out of memory\n");
        return 1;
    }
    jack_ringbuffer_mlock(h->work_ring);
    jack_ringbuffer_mlock(h->resp_ring);
    jack_ringbuffer_mlock(h->req_ring);
    jack_ringbuffer_mlock(h->status_ring);

    h->urid_map.handle = NULL;
    h->urid_map.map = urid_map_fn;
    h->log.handle = NULL;
    h->log.printf = log_printf_fn;
    h->log.vprintf = log_vprintf_fn;

    h->urid_atom_Sequence = urid_map_fn(NULL, LV2_ATOM__Sequence);
    h->urid_atom_Int = urid_map_fn(NULL, LV2_ATOM__Int);
    h->urid_patch_Set = urid_map_fn(NULL, LV2_PATCH__Set);
    h->urid_patch_property = urid_map_fn(NULL, LV2_PATCH__property);
    h->urid_patch_value = urid_map_fn(NULL, LV2_PATCH__value);
    h->urid_model_Path = urid_map_fn(NULL, MODEL_URI);
    (void)urid_map_fn(NULL, LV2_ATOM__Object);
    (void)urid_map_fn(NULL, LV2_ATOM__URID);
    (void)urid_map_fn(NULL, LV2_ATOM__Path);
    (void)urid_map_fn(NULL, LV2_ATOM__Float);
    (void)urid_map_fn(NULL, LV2_PATCH__Get);
    (void)urid_map_fn(NULL, LV2_UNITS__frame);
    (void)urid_map_fn(NULL, LV2_BUF_SIZE__maxBlockLength);

    h->plugin_dl = NULL;
    const LV2_Descriptor *desc = (const LV2_Descriptor *)open_plugin_descriptor(plugin_path, &h->plugin_dl);
    if (!desc) {
        return 1;
    }
    if (!desc->instantiate || !desc->connect_port || !desc->run || !desc->cleanup) {
        fprintf(stderr, "[jnam-nam] Plugin descriptor is incomplete\n");
        return 1;
    }

    jack_status_t jstatus;
    h->client = jack_client_open(client_name, JackNoStartServer, &jstatus);
    if (!h->client) {
        fprintf(stderr, "[jnam-nam] Cannot open JACK client '%s': status 0x%x\n", client_name, jstatus);
        return 1;
    }
    h->max_block = (int32_t)jack_get_buffer_size(h->client);
    if (h->max_block <= 0) h->max_block = 512;
    double sample_rate = (double)jack_get_sample_rate(h->client);

    h->in_port = jack_port_register(h->client, "input", JACK_DEFAULT_AUDIO_TYPE,
                                    JackPortIsInput, 0);
    h->out_port = jack_port_register(h->client, "output", JACK_DEFAULT_AUDIO_TYPE,
                                     JackPortIsOutput, 0);
    if (!h->in_port || !h->out_port) {
        fprintf(stderr, "[jnam-nam] Cannot register JACK ports\n");
        return 1;
    }

    h->options[0].context = LV2_OPTIONS_INSTANCE;
    h->options[0].subject = 0;
    h->options[0].key = urid_map_fn(NULL, LV2_BUF_SIZE__maxBlockLength);
    h->options[0].size = sizeof(int32_t);
    h->options[0].type = h->urid_atom_Int;
    h->options[0].value = &h->max_block;
    memset(&h->options[1], 0, sizeof(h->options[1]));

    lv2_atom_forge_init(&h->forge_template, &h->urid_map);

    for (int i = 0; i < 2; ++i) {
        Instance *inst = &h->inst[i];
        inst->host = h;
        inst->index = i;
        inst->desc = desc;
        inst->input_level = 0.0f;
        inst->output_level = 0.0f;
        inst->quality_scale = 1.0f;
        inst->schedule.handle = inst;
        inst->schedule.schedule_work = schedule_work_fn;

        LV2_Feature sched_feature = { LV2_WORKER__schedule, &inst->schedule };
        LV2_Feature map_feature = { LV2_URID__map, &h->urid_map };
        LV2_Feature log_feature = { LV2_LOG__log, &h->log };
        LV2_Feature opts_feature = { LV2_OPTIONS__options, h->options };
        const LV2_Feature *features[] = {
            &sched_feature, &map_feature, &log_feature, &opts_feature, NULL
        };
        const char *bundle = plugin_path;
        char bundle_dir[PATH_MAX];
        strncpy(bundle_dir, bundle, sizeof(bundle_dir) - 1);
        bundle_dir[sizeof(bundle_dir) - 1] = '\0';
        char *slash = strrchr(bundle_dir, '/');
        if (slash) *slash = '\0';

        inst->handle = desc->instantiate(desc, sample_rate, bundle_dir, features);
        if (!inst->handle) {
            fprintf(stderr, "[jnam-nam] Plugin instantiate failed for instance %d\n", i);
            return 1;
        }
        inst->worker = (const LV2_Worker_Interface *)desc->extension_data(LV2_WORKER__interface);
        connect_fixed_ports(h, inst);
        reset_notify_buffer(h, inst);
        build_empty_control(h, inst);
    }

    pthread_t worker_thread;
    if (pthread_create(&worker_thread, NULL, worker_main, h) != 0) {
        fprintf(stderr, "[jnam-nam] Cannot start worker thread\n");
        return 1;
    }

    jack_set_process_callback(h->client, jack_process_cb, h);
    if (jack_activate(h->client) != 0) {
        fprintf(stderr, "[jnam-nam] Cannot activate JACK client\n");
        h->running = 0;
        sem_post(&h->work_sem);
        return 1;
    }
    fprintf(stderr, "[jnam-nam] Ready (client=%s, plugin=%s, initial=%s)\n",
            client_name, plugin_path, h->desired_path);

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = signal_handler;
    sigaction(SIGINT, &sa, NULL);
    sigaction(SIGTERM, &sa, NULL);
    signal(SIGPIPE, SIG_IGN);

    int flags = fcntl(STDIN_FILENO, F_GETFL, 0);
    if (flags >= 0) fcntl(STDIN_FILENO, F_SETFL, flags | O_NONBLOCK);
    char linebuf[8192];
    size_t linelen = 0;
    bool stdin_eof = false;
    char last_status[PATH_MAX_LEN];
    last_status[0] = '\0';

    while (h->running && !g_stop_requested) {
        if (!stdin_eof) {
            struct pollfd pfd = { .fd = STDIN_FILENO, .events = POLLIN };
            poll(&pfd, 1, 15);
            char chunk[1024];
            ssize_t n = read(STDIN_FILENO, chunk, sizeof(chunk));
            if (n > 0) {
                for (ssize_t i = 0; i < n; ++i) {
                    if (chunk[i] == '\n') {
                        linebuf[linelen] = '\0';
                        handle_command(h, linebuf);
                        linelen = 0;
                    } else if (linelen < sizeof(linebuf) - 1) {
                        linebuf[linelen++] = chunk[i];
                    }
                }
            } else if (n == 0) {
                stdin_eof = true;
            }
        } else {
            struct timespec ts = { .tv_sec = 0, .tv_nsec = 15000000 };
            nanosleep(&ts, NULL);
        }

        StatusSlot st;
        while (jack_ringbuffer_read_space(h->status_ring) >= sizeof(st)) {
            if (jack_ringbuffer_read(h->status_ring, (char *)&st, sizeof(st)) != sizeof(st)) break;
            st.path[0][PATH_MAX_LEN - 1] = '\0';
            st.path[1][PATH_MAX_LEN - 1] = '\0';
            int a = st.active_slot;
            if (a < 0 || a > 1) a = 0;
            const char *active = st.path[a];
            if (active[0] != '\0' && strcmp(active, last_status) != 0) {
                if (status_file) write_status_file(status_file, active);
                strncpy(last_status, active, sizeof(last_status) - 1);
                last_status[sizeof(last_status) - 1] = '\0';
                fprintf(stderr, "[jnam-nam] Active model: %s\n", active);
            }
        }
    }

    fprintf(stderr, "[jnam-nam] Shutting down\n");
    h->running = 0;
    sem_post(&h->work_sem);
    jack_deactivate(h->client);
    pthread_join(worker_thread, NULL);
    jack_client_close(h->client);
    for (int i = 0; i < 2; ++i) {
        if (h->inst[i].worker && h->inst[i].worker->end_run) {
            h->inst[i].worker->end_run(h->inst[i].handle);
        }
        if (h->inst[i].handle) h->inst[i].desc->cleanup(h->inst[i].handle);
    }
    if (h->plugin_dl) dlclose(h->plugin_dl);
    sem_destroy(&h->work_sem);
    return 0;
}
