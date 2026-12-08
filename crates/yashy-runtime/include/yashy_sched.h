/* Deterministic cooperative scheduler engine (phase 10, task 6).
 *
 * Not part of the generated-code ABI. The runtime's thread/channel wrappers
 * route here when `yashy_sched_active()` is true; `tests/sched.c` drives the
 * engine directly to prove the 1-vs-N-worker trace-equivalence property.
 */
#ifndef YASHY_SCHED_H
#define YASHY_SCHED_H

#include "yashy_runtime.h"

#include <stdio.h>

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

/* The running task's handle (0 for main), or -2 when the scheduler is
 * not active. The runtime's mutex wrappers record it as the lock
 * holder so a state dump can name who holds each mutex. */
long long yashy_sched_current_handle(void);

/* Name a channel with the runtime wrapper's creation id, so a state
 * dump's channel rows correlate with the trace's `ptr` field. */
void yashy_sched_chan_set_id(sched_chan *chan, long long id);

/* Write the scheduler state at trace sequence `seq` to `out`: the
 * virtual clock, every task's state and block reason, and every live
 * channel with its queued items. Used by the trace stop hook
 * (`YASHY_TRACE_STOP_AT`) that checkpoint step-back replays to. */
void yashy_sched_dump(FILE *out, long long seq);

/* An in-process scheduler checkpoint (phase 2b): a deep copy of the
 * virtual clock, every spawned task (scalar state, fiber stack, saved
 * context, blocked-transfer stash), every live channel (ring contents
 * and wait queues) and every live mutex's holder.
 * `yashy_sched_checkpoint_restore` rolls
 * the scheduler back to the capture point in the same process, so a
 * debugger can rewind without re-executing from the start.
 *
 * POSIX only: a `ucontext_t` is a plain, copyable struct, while a
 * Windows fiber's context is an opaque OS object, so capture returns
 * NULL there (restart-and-replay remains the Windows mechanism).
 * The main task's own stack/context are excluded by design — main is
 * the driver of the rewind, as in restart-and-replay. With heap
 * tracking on (`YASHY_CHECKPOINT_HEAP=1`) the checkpoint also carries
 * a heap snapshot (see yashy_runtime.h), so the bytes and liveness of
 * blocks the stacks point to rewind too; with it off, only the
 * scheduler/channel/lock state is copied. Contract: no task, channel
 * or mutex is freed between capture and restore (a debugger
 * stop-the-world point satisfies this), and restore runs on the main
 * task. */
typedef struct sched_checkpoint sched_checkpoint;

/* Capture now. When called from a spawned task, the capture point is
 * that task's continuation: after a restore resumes it, this call
 * returns again — `yashy_sched_checkpoint_returns` is then 2, vs 1 on
 * the first return. NULL when unsupported or the scheduler is off. */
sched_checkpoint *yashy_sched_checkpoint_capture(void);
int yashy_sched_checkpoint_returns(const sched_checkpoint *checkpoint);
int yashy_sched_checkpoint_restore(sched_checkpoint *checkpoint);
void yashy_sched_checkpoint_free(sched_checkpoint *checkpoint);

/* An in-process checkpoint ring: a debugger session takes one checkpoint
 * every `every` trace events, keeps the most recent `configure`d budget
 * worth, and rewinds to the nearest one at or before a target instead of
 * re-executing from event 0. `budget_bytes` 0 means "no budget".
 *
 * Checkpoints are deliberately not written to the trace file: a
 * checkpoint holds absolute stack and heap addresses, so it is only
 * meaningful in the process that took it. The trace file stays
 * schema 1; `yashyc replay --to` keeps restarting from the start
 * (restart-and-replay), and nearest-checkpoint stepping belongs to a
 * live session (phase 3). This is the runtime half of that session.
 *
 * `note` is called by the trace hook after each recorded event; it
 * captures when `seq % every == 0` and the scheduler is active. It
 * stops capturing once the budget is exhausted or the ring is full,
 * keeping the earlier checkpoints (as the design's budget rule says).
 * `nearest` returns the checkpoint at or before `seq` (still owned by
 * the ring) and reports its 1-based position, the ring's size, and how
 * many events a forward replay would cover. NULL when no checkpoint
 * covers the target. `configure` releases an existing ring; `free`
 * releases the checkpoints. */
int yashy_sched_checkpoint_ring_configure(long long every,
                                          long long budget_bytes);
void yashy_sched_checkpoint_ring_note(long long seq);
sched_checkpoint *yashy_sched_checkpoint_ring_nearest(long long seq,
                                                      long long *at_index,
                                                      long long *of_count,
                                                      long long *replay_distance);
int yashy_sched_checkpoint_ring_count(void);
int yashy_sched_checkpoint_ring_exhausted(void);
void yashy_sched_checkpoint_ring_freeze(void);
void yashy_sched_checkpoint_ring_free(void);
/* An estimate of the bytes a checkpoint owns, used only for the ring
 * budget. */
size_t yashy_sched_checkpoint_size(const sched_checkpoint *checkpoint);

/* Lock-state bridge (implemented by runtime.c, where the live-mutex
 * registry lives). The scheduler checkpoints also carry, per live
 * mutex, its creation id and current holder task id, so a rewind does
 * not leave a mutex owned by a task that never took it. `relink`
 * rebuilds the registry from the captured ids and is called before a
 * heap restore, which releases the mutexes created after the capture;
 * both refuse (return 0) when a captured mutex is no longer live. */
long long yashy_sched_mutex_snapshot_count(void);
long long yashy_sched_mutex_snapshot_save(long long *ids, long long *holders,
                                          long long max);
int yashy_sched_mutex_snapshot_relink(const long long *ids, long long count);
int yashy_sched_mutex_snapshot_restore(const long long *ids,
                                       const long long *holders,
                                       long long count);

#ifdef __cplusplus
}
#endif

#endif /* YASHY_SCHED_H */