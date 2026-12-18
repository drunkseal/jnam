#define _GNU_SOURCE
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <math.h>
#include <unistd.h>
#include <signal.h>
#include <stdatomic.h>
#include <sys/socket.h>
#include <arpa/inet.h>
#include <jack/jack.h>

#define RING_SIZE 256
#define RING_MASK (RING_SIZE - 1)
#define PACKET_MAGIC 0x4A4E4D31u /* JNM1 */
#define UPDATE_USEC 33000

typedef struct {
    float out_rms_l;
    float out_rms_r;
    float out_peak_l;
    float out_peak_r;
    float in_rms_l;
    float in_rms_r;
    float in_peak_l;
    float in_peak_r;
} MeterBlock;

typedef struct {
    uint32_t magic;
    float out_rms_l;
    float out_rms_r;
    float out_peak_l;
    float out_peak_r;
    float in_rms_l;
    float in_rms_r;
    float in_peak_l;
    float in_peak_r;
} MeterPacket;

static jack_client_t *client = NULL;
static jack_port_t *port_out_l = NULL;
static jack_port_t *port_out_r = NULL;
static jack_port_t *port_in_l = NULL;
static jack_port_t *port_in_r = NULL;

static MeterBlock ring[RING_SIZE];
static atomic_uint write_idx = 0;

static volatile int running = 1;

static void sig_handler(int sig) {
    (void)sig;
    running = 0;
}

static float clamp_sample(float v) {
    if (!isfinite(v)) return 0.0f;
    return v;
}

static void measure_pair(
    const jack_default_audio_sample_t *l,
    const jack_default_audio_sample_t *r,
    jack_nframes_t nframes,
    float *rms_l, float *rms_r,
    float *peak_l, float *peak_r
) {
    double sum_l = 0.0;
    double sum_r = 0.0;
    float pk_l = 0.0f;
    float pk_r = 0.0f;

    for (jack_nframes_t i = 0; i < nframes; i++) {
        float sl = clamp_sample(l[i]);
        float sr = clamp_sample(r[i]);
        sum_l += (double)sl * (double)sl;
        sum_r += (double)sr * (double)sr;
        float al = fabsf(sl);
        float ar = fabsf(sr);
        if (al > pk_l) pk_l = al;
        if (ar > pk_r) pk_r = ar;
    }

    *rms_l = (float)sqrt(sum_l / (double)nframes);
    *rms_r = (float)sqrt(sum_r / (double)nframes);
    *peak_l = pk_l;
    *peak_r = pk_r;
}

static int process_callback(jack_nframes_t nframes, void *arg) {
    (void)arg;
    const jack_default_audio_sample_t *out_l =
        (const jack_default_audio_sample_t *)jack_port_get_buffer(port_out_l, nframes);
    const jack_default_audio_sample_t *out_r =
        (const jack_default_audio_sample_t *)jack_port_get_buffer(port_out_r, nframes);
    const jack_default_audio_sample_t *in_l =
        (const jack_default_audio_sample_t *)jack_port_get_buffer(port_in_l, nframes);
    const jack_default_audio_sample_t *in_r =
        (const jack_default_audio_sample_t *)jack_port_get_buffer(port_in_r, nframes);

    if (!out_l || !out_r || !in_l || !in_r || nframes == 0) return 0;

    MeterBlock block;
    measure_pair(out_l, out_r, nframes,
                 &block.out_rms_l, &block.out_rms_r,
                 &block.out_peak_l, &block.out_peak_r);
    measure_pair(in_l, in_r, nframes,
                 &block.in_rms_l, &block.in_rms_r,
                 &block.in_peak_l, &block.in_peak_r);

    uint32_t w = atomic_load_explicit(&write_idx, memory_order_relaxed);
    ring[w & RING_MASK] = block;
    atomic_store_explicit(&write_idx, w + 1, memory_order_release);
    return 0;
}

int main(int argc, char **argv) {
    const char *host = (argc > 1 && argv[1][0]) ? argv[1] : "127.0.0.1";
    int port = (argc > 2) ? atoi(argv[2]) : 5560;
    if (port <= 0 || port > 65535) port = 5560;

    signal(SIGINT, sig_handler);
    signal(SIGTERM, sig_handler);
    signal(SIGPIPE, SIG_IGN);

    jack_status_t status;
    client = jack_client_open("jnam-meter", JackNullOption, &status);
    if (!client) {
        fprintf(stderr, "[meter] Error: Could not connect to JACK server.\n");
        return 1;
    }

    port_out_l = jack_port_register(client, "out_l", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    port_out_r = jack_port_register(client, "out_r", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    port_in_l = jack_port_register(client, "in_l", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    port_in_r = jack_port_register(client, "in_r", JACK_DEFAULT_AUDIO_TYPE, JackPortIsInput, 0);
    if (!port_out_l || !port_out_r || !port_in_l || !port_in_r) {
        fprintf(stderr, "[meter] Error: Could not register meter ports.\n");
        jack_client_close(client);
        return 1;
    }

    jack_set_process_callback(client, process_callback, NULL);
    if (jack_activate(client) != 0) {
        fprintf(stderr, "[meter] Error: Could not activate JACK client.\n");
        jack_client_close(client);
        return 1;
    }

    int sock = socket(AF_INET, SOCK_DGRAM, 0);
    struct sockaddr_in dest;
    memset(&dest, 0, sizeof(dest));
    dest.sin_family = AF_INET;
    dest.sin_port = htons((uint16_t)port);
    if (inet_pton(AF_INET, host, &dest.sin_addr) != 1) {
        dest.sin_addr.s_addr = htonl(INADDR_LOOPBACK);
    }

    uint32_t read_idx = 0;

    while (running) {
        usleep(UPDATE_USEC);
        uint32_t w = atomic_load_explicit(&write_idx, memory_order_acquire);
        if ((uint32_t)(w - read_idx) > RING_SIZE) {
            read_idx = w - RING_SIZE;
        }

        double sum_out_l = 0.0, sum_out_r = 0.0;
        double sum_in_l = 0.0, sum_in_r = 0.0;
        float pk_out_l = 0.0f, pk_out_r = 0.0f;
        float pk_in_l = 0.0f, pk_in_r = 0.0f;
        uint32_t count = 0;

        while (read_idx != w) {
            MeterBlock b = ring[read_idx & RING_MASK];
            float orl = clamp_sample(b.out_rms_l);
            float orr = clamp_sample(b.out_rms_r);
            float irl = clamp_sample(b.in_rms_l);
            float irr = clamp_sample(b.in_rms_r);
            sum_out_l += (double)orl * (double)orl;
            sum_out_r += (double)orr * (double)orr;
            sum_in_l += (double)irl * (double)irl;
            sum_in_r += (double)irr * (double)irr;
            if (b.out_peak_l > pk_out_l) pk_out_l = b.out_peak_l;
            if (b.out_peak_r > pk_out_r) pk_out_r = b.out_peak_r;
            if (b.in_peak_l > pk_in_l) pk_in_l = b.in_peak_l;
            if (b.in_peak_r > pk_in_r) pk_in_r = b.in_peak_r;
            count++;
            read_idx++;
        }

        MeterPacket packet;
        memset(&packet, 0, sizeof(packet));
        packet.magic = PACKET_MAGIC;
        if (count > 0) {
            packet.out_rms_l = (float)sqrt(sum_out_l / (double)count);
            packet.out_rms_r = (float)sqrt(sum_out_r / (double)count);
            packet.out_peak_l = pk_out_l;
            packet.out_peak_r = pk_out_r;
            packet.in_rms_l = (float)sqrt(sum_in_l / (double)count);
            packet.in_rms_r = (float)sqrt(sum_in_r / (double)count);
            packet.in_peak_l = pk_in_l;
            packet.in_peak_r = pk_in_r;
        }

        if (sock >= 0) {
            sendto(sock, &packet, sizeof(packet), 0,
                   (struct sockaddr *)&dest, sizeof(dest));
        }
    }

    if (sock >= 0) close(sock);
    jack_deactivate(client);
    jack_client_close(client);
    return 0;
}
