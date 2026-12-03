/* Deterministic cooperative scheduler engine (phase 10, task 6).
 *
 * Not part of the generated-code ABI. The runtime's thread/channel wrappers
 * route here when `yashy_sched_active()` is true; `tests/sched.c` drives the
 * engine directly to prove the 1-vs-N-worker trace-equivalence property.
 */
#ifndef YASHY_SCHED_H
#define YASHY_SCHED_H

#include "yashy_runtime.h"

#ifdef __cplusplus
extern "C" {
#endif

typedef struct sched_chan sched_chan;

/* Convert the caller's thread and begin cooperative scheduling. */
void yashy_sched_init(long long base_ms);
int yashy_sched_active(void);

/* Run the ready queue until every task is done (or a timer advances). */
void yashy_sched_run(void);

int yashy_sched_spawn(yashy_thread_entry entry, const void *arg, long long arg_size);
int yashy_sched_join(int handle);

sched_chan *yashy_sched_chan_new(long long capacity);
void yashy_sched_chan_free(sched_chan *chan);
char yashy_sched_chan_send(sched_chan *chan, const void *item, long long size);
char yashy_sched_chan_recv(sched_chan *chan, void *out_item, long long size);
char yashy_sched_chan_try_recv(sched_chan *chan, void *out_item, long long size);
void yashy_sched_chan_close(sched_chan *chan);

/* The virtual millisecond clock, advanced only by the scheduler. */
long long yashy_sched_now_ms(void);
void yashy_sched_sleep(long long ms);

#ifdef __cplusplus
}
#endif

#endif /* YASHY_SCHED_H */