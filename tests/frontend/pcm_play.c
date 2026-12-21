// A player for tests/frontend/virtio_snd.mjs, without a C library (i386 Linux system calls): opens
// /dev/snd/pcmC0D0p, sets S16_LE, 2 channels, 48000 Hz (the kernel chooses the rest), prepares and writes
// 9600 frames (0.2 s) of a known pattern, then drains. Exit status 0, or the step that failed (1-5).
// Build: clang --target=i386-linux-gnu -ffreestanding -fno-stack-protector -nostdlib -static -O2 -o pcm_play pcm_play.c

typedef unsigned int u32;
typedef short s16;

static int sys3(int n, int a, int b, int c)
{
    int r;
    __asm__ volatile("int $0x80" : "=a"(r) : "a"(n), "b"(a), "c"(b), "d"(c) : "memory");
    return r;
}

// struct snd_pcm_hw_params (include/uapi/sound/asound.h): flags, 3 + 5 masks of 8 words, 12 + 9 intervals
// (min, max, flags), rmask, cmask, info, msbits, rate_num, rate_den, fifo_size, 64 bytes: 604 bytes
struct interval { u32 min, max, flags; };
struct hw_params {
    u32 flags;
    u32 masks[8][8];
    struct interval intervals[21];
    u32 rmask, cmask, info, msbits, rate_num, rate_den, fifo_size;
    unsigned char reserved[64];
};
struct xferi { int result; void *buf; u32 frames; };

#define HW_PARAMS 0xC25C4111u   // _IOWR('A', 0x11, 604 bytes)
#define PREPARE 0x4140u         // _IO('A', 0x40)
#define WRITEI 0x400C4150u      // _IOW('A', 0x50, 12 bytes)
#define DRAIN 0x4144u           // _IO('A', 0x44)
#define FRAMES 9600

static struct hw_params p;
static s16 samples[2 * FRAMES];

void _start(void)
{
    int status = 0;
    int fd = sys3(5, (int)"/dev/snd/pcmC0D0p", 2, 0);       // open, O_RDWR
    if(fd < 0) { status = 1; goto out; }
    for(int m = 0; m < 8; m++) for(int w = 0; w < 8; w++) p.masks[m][w] = ~0u;
    for(int i = 0; i < 21; i++) { p.intervals[i].min = 0; p.intervals[i].max = ~0u; }
    p.masks[0][0] = 1u << 3;                                // access: RW_INTERLEAVED
    p.masks[1][0] = 1u << 2;                                // format: S16_LE
    p.masks[1][1] = 0;
    for(int w = 2; w < 8; w++) p.masks[1][w] = 0;
    p.intervals[2].min = p.intervals[2].max = 2;            // channels
    p.intervals[3].min = p.intervals[3].max = 48000;        // rate
    p.rmask = ~0u;
    if(sys3(54, fd, (int)HW_PARAMS, (int)&p) < 0) { status = 2; goto out; }
    if(sys3(54, fd, (int)PREPARE, 0) < 0) { status = 3; goto out; }
    // the pattern: left i * 3 - 14400, right its negation
    for(int i = 0; i < FRAMES; i++) { samples[2 * i] = (s16)(i * 3 - 14400); samples[2 * i + 1] = (s16)-(i * 3 - 14400); }
    for(u32 done = 0; done < FRAMES; )
    {
        struct xferi x = { 0, samples + 2 * done, FRAMES - done };
        if(sys3(54, fd, (int)WRITEI, (int)&x) < 0 || x.result <= 0) { status = 4; goto out; }
        done += (u32)x.result;
    }
    if(sys3(54, fd, (int)DRAIN, 0) < 0) status = 5;
out:
    sys3(1, status, 0, 0);                                  // exit
    for(;;) {}
}
