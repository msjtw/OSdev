# BLK integration acceptance

Run from `kernel/`:

```sh
python -m pytest --kernel-profile=release --rootfs-image=/path/to/fresh-busybox.ext4 \
  tests/test_blk_acceptance.py tests/test_blk_debug.py
```

Requires RV32-capable GDB with Python, QEMU, Rust, clang, and e2fsprogs.
The debugger suite builds a symbol-bearing release kernel into pytest's isolated
target directory. It does not patch production sources or install kernel hooks.
GDB/serial logs and command files are retained in each test's temporary directory.
Debugger sessions have bounded subprocess deadlines.

## Evidence and boundaries

| Test | What actually runs / verifies |
|---|---|
| Concurrent readers | Two ordinary guest processes read and compare every byte of a 64 KiB file twice, including seek and EOF, then the parent checks both exit statuses. |
| Debugger preflight | Stops actual scheduled init, observes current Process, detaches and boots the same guest. |
| Raw server requests | Real embedded BLK, kernel IPC copy/reply machinery, queue and QEMU block device, on a new 1 MiB zero-filled **non-root** disk. |
| Cache observation | Repeated block read adds no available-ring entry; a new block adds one. Eighteen other blocks evict the initial block, whose reread submits I/O. Explicit clean-cache FLUSH adds one and used catches up. Descriptor targets remain inside the pinned workspace. |
| Idle periodic writeback | A second dirty block persists without a client FLUSH. With the original waiter asleep, timer POLLs progress writeback and hardware flush; available, used and consumed indices confirm completion. Host verifies its bytes after guest teardown. |
| Durability | Host reopens the raw file after successful device FLUSH and QEMU termination; verifies the complete written block and every untouched byte. WRITE acknowledgement alone is never used as persistence evidence. |
| Cancellation | Ordinary guest probe invokes actual sync/block IPC. Debugger injects pending SIGUSR1 or SIGKILL at the real interruptible wait checkpoint. Production cancel_call executes; pending-call identity clears. Caught signal returns EINTR and executes its handler; fatal signal exits with shell status 137. Subsequent exec/sync succeed. |
| Teardown | BLK enters normal exit via syscall dispatch. At the scheduler, debugger invokes the real Process::free cleanup; state becomes Unused. Observed heap deallocations provide a positive control, and none may overlap reserved DMA. Reservation address and claimed flag remain unchanged. |

The raw experiment takes control of an existing **kernel-stamped** request,
detaches its original init waiter, and reuses that request only after each reply
completes. It is not an ordinary public raw-write interface and does not prove
kernel-client WRITE construction or userspace authorization. Those have
separate host/IPC tests. No authorization rule is changed.

Signals in the cancellation experiment are injected into pending state;
signal-sending permissions and sender syscalls belong to the ordinary signal
regressions. The cancellation is deliberately arranged before BLK handles the
request, so this is not evidence of cancellation after accepted dirty writes or
physical DMA issuance; deterministic driver/service tests cover those states.
Scoped ext4 calls defer signals and are not expected to return immediate EINTR.

The teardown experiments invoke production cleanup externally after real exit;
it does not claim a parent actually reaped BLK via waitid. It observes retention
through that cleanup, not safe reclamation/restart. One variant exits with an
issued read whose matching used completion has not been consumed by the driver
(available index is one ahead of the driver's consumed index). This establishes
active-workspace teardown; it does not assert the physical device is still
writing memory at the exact exit instant. Fixed queue-layout offsets used by the debugger match the current
repr(C) eight-entry ring and are cross-checked against descriptor targets and
available/used indices.

Use these real-guest results alongside the existing production host tests for
queued work, allocation failure, dirty ordering and stale replies.
Do not describe the debugger-controlled mechanisms above as ordinary public
raw access, natural signal timing or parent-driven reaping. Retain
the ext4-write probe's existing skip. Neither these tests nor raw-device writes
enable filesystem mutation or a device-recovery framework.

## Recorded validation

- Combined acceptance and regression selection: **60 passed**, fresh
  `/tmp/opencode/blk030-rootfs.ext4` BusyBox-only image, release profile.
  Log: `/tmp/opencode/blk030-final-tests.log`.
- Driver/cache/service host suite: **19 passed**.
  Log: `/tmp/opencode/blk030-final-driver.log`.
- Final strengthened cancellation assertions (pending identity and actual
  destination request both removed), raw persistence and teardown rerun:
  **4 passed**. Log: `/tmp/opencode/blk030-debug-final.log`.

Production sources and `kernel/task_blk.md` were intentionally not edited for
this test-only increment.

## Final production architecture

This section describes the post-BLK-024 path, not the historical migration
adapters. `kernel/task_blk.md` records which implementation was active for each
earlier ticket.

### Ownership and reuse

```text
BusyBox/application -> kernel VFS/ext4 -> owned block IPC
                    -> userspace BLK cache/driver -> virtio MMIO/DMA
```

BLK owns the sole hardware driver, eight-entry virtqueue, request header/status,
bounce buffer and 16-entry write-back cache. The extraction reused negotiation,
descriptor construction, memory fences, sector conversion, status checking and
cache replacement/write-back policy, adapting them to deferred completion.
The kernel retains resource selection/reservation/mapping, IPC client and
coalesced polling; it reads MMIO identity but never resets/negotiates/submits.
The kernel's normal Cargo dependency graph no longer includes `blk_driver`.
Building and embedding that separate ELF is intentional, like UART/TTY.

EXT4 and VFS remain in the kernel. Filesystem offsets are converted to device
logical blocks in `fs.rs`, not inside BLK. Ext4 mutation remains rejected.

### Protocol

`serverlib::blk` operations are `CUSTOM_BIT | 0x400` through `0x404`:

| Operation | Six argument words | Successful result / reply |
|---|---|---|
| INFO | `[0, pointer, 16, 0, 0, 0]` | `0`; exactly 16 copied bytes |
| READ_BLOCK | `[low32, pointer, length, high32, 0, 0]` | One block's byte count and exactly that many copied bytes |
| WRITE_BLOCK | Same index/payload shape | One block's byte count accepted into cache; no reply bytes |
| FLUSH | All zero | `0`, no bytes, after preceding writeback and device FLUSH |
| POLL | `[flush_due_boolean, 0, 0, 0, 0, 0]` | `0`, bounded service progress, not hardware completion |

INFO is little-endian `u32 block_size`, `u32 reserved=0`, `u64 block_count`.
Read/write length equals the negotiated logical block size and the full u64
index must be in range. Virtio sectors are 512 bytes; they are not interchangeable
with the negotiated logical-block index. Arithmetic and geometry are checked.

Only kernel-stamped senders are currently authorized. POLL remains internal.
Pointer/length words describe IPC copies, never direct device DMA. Owned kernel
buffers outlive caller pointers and the client checks actual copied length,
not merely the allocation length. Malformed success replies map to EIO.
Defined transport/block errors include EPERM, ENOSYS, EINVAL, EOVERFLOW, ENOMEM,
EFAULT, ESRCH, EINTR and EIO; unknown server errors map to EIO in the client.

WRITE acceptance is not durability. FIFO/barrier processing prevents later
requests overtaking FLUSH. A failed dirty eviction retains dirty data, failed
fills do not publish partial replacement data, and failed device flush remains
retryable even after cache writeback has completed.

### Startup, resources and heaps

Init is the first ordinary allocation, PID 1. UART, TTY and BLK get allocated
PIDs passed through configuration/Args; no server PID is hard-coded. Their
ELFs load before scheduling. On its process kernel stack, init releases the
scheduler's process lock, installs kernelvec, enables interrupts, performs INFO
and root mount, then execs BusyBox without changing PID.

BLK startup Args:

```text
blk_driver <mmio-address> <dma-virtual-base> <dma-physical-base> <dma-size>
```

The kernel maps one selected MMIO page and an 8192-byte, 4096-aligned physically
contiguous reservation at BLK virtual address `0x30000000`. Physical placement
is allocated at boot, not fixed. The workspace's first page contains the
structure-derived queue/header/status layout; its second page is the 4096-byte
bounce buffer. Unsupported geometry is rejected instead of truncating transfers.
BLK derives device addresses by checked workspace-offset translation.

Each server uses serverlib entry/Args/IPC/panic handling and the shared linker.
BLK, UART and TTY each default to a fixed 64 KiB heap, with `BLK_HEAP_SIZE`,
`UART_HEAP_SIZE` and `TTY_HEAP_SIZE` build overrides. Heap storage is distinct
from the pinned DMA workspace; BLK does not grow it through brk/mmap.

The reservation survives failed exec, caller/server exit and process cleanup.
It is not an owned process frame and is not inherited through ordinary VM clone.
There is no general DMA allocator, physical-address syscall, IOMMU, reclamation
or safe-restart protocol. Client cancellation never permits premature reuse of
an issued request's workspace.

### Timing, locking and cancellation

On the current QEMU 10 MHz timebase, interrupts are armed 10,000 time units
ahead (nominally 1 ms). BLK polling work is marked on every interrupt; a bounded
100-interrupt divider retains UART's nominal 100 ms logical tick. Flush-due is
set on the first logical tick and then every ten logical ticks (nominally 1 s).
These are timer-derived counts, not a wall-clock deadline guarantee when
interrupt handling is delayed. Fast polls do not advance the writeback clock.

Scheduler context delivers at most one outstanding POLL plus sticky pending/
due state. Enqueue failure retains work. Replies are collected before further
delivery; POLL acknowledges even if hardware remains busy. Periodic flush skips
clean caches; explicit FLUSH still requires hardware flush.

No KERNEL, process or interrupt-disabling cache/table guard may span blocking
disk IPC. The VFS snapshots Arc/inode metadata before dropping its table lock.
A sleepable per-open gate serializes reads/seeks across disk waits, preserving
shared offsets after dup/fork. Position updates follow successful copy-out.
The pinned ext4 read paths have owned block buffers, not internal mutex guards.

The infallible ext4 callback borrows the scheduled Process through a scoped,
per-process caller context; nested scopes are rejected and RAII clears it.
Signals are deferred during that scope, because ext4 cannot return an IPC
interruption as a filesystem error. Ordinary block calls remain interruptible:
cancellation removes pending-call identity and the destination request.
Already-issued writes may finish locally and cannot be rolled back.
Actual ext4 read failures retain the preexisting panic/fail-stop behavior.

### Unsupported recovery and scope

There is no service discovery, readiness handshake, supervisor, timeout/reset
recovery, automatic restart or permanent kernel fallback. Dead-peer polling is
disabled, but existing generic IPC waits do not guarantee automatic failure
wakeup on server death; block work can stall. A wedged device must not produce a
kernel device-completion spin loop or block unrelated UART/TTY scheduling.

This is BLK extraction only: not EXT4/VFS/SYSTEM extraction, writable ext4,
general DMA services, SMP/IOMMU support or device recovery.

## Full-suite follow-up: boot-topology assumptions

The initial BLK-031 full release run completed with 100 passed, 6 failed and
1 expected ext4-write skip. Five failures came from stale fixture assumptions:
the process-limit probe omitted BLK's occupied slot, and UART/TTY probes treated
EPERM as a unique UART identifier even though BLK also rejects those requests.

The process probe now expects `32 - 4 - 1 = 27` children (init plus three servers,
then the test parent). Exhaustion, EAGAIN, reaping and slot reuse assertions
remain intact. UART/TTY tests use a symbol-bearing release kernel and read its
actual configured peer PIDs externally through GDB after boot. The host passes
those values as arguments to raw-ELF probes; no public discovery operation,
fixed peer PID or production authorization change was introduced.

All 18 resource-limit/UART/TTY cases passed after these corrections:
`/tmp/opencode/blk031-stale-retry.log`. The earlier helper-only failure and its
correction are retained in `/tmp/opencode/blk031-stale.log`.
The debug-runtime async-exec timeout is a separate unresolved result; these
targeted passes are not a new full-suite pass.

### Final release run after profile alignment and cache cleanup

`/tmp/opencode/blk031-cleared-release.log` records **106 passed, 1 expected
ext4-write skip**, 471.11 seconds; machine-readable results are in
`/tmp/opencode/blk031-cleared-results.xml`. All 107 collected cases completed.
The four library host suites also passed (76 tests total).

Runtime and serverlib guest regression clients now follow `--kernel-profile`.
The original async-exec failure is resolved for the requested release run without
stripping guest ELFs or relaxing the runtime assertions/timeouts.

The optional debug-kernel cross-check remains unsuccessful: even an isolated
read smoke test with a 120-second boot budget logs root mount but never reaches
a responsive shell. See `/tmp/opencode/blk031-debug-confirm.log` and
`/tmp/opencode/blk031-debug-timing.log`. Do not generalize the release success
to debug-kernel support or describe this new observation as an exec-client
profile mismatch. No production code was changed to mask it.

The user accepted release-only verification for closure of BLK-031 and waived
debug-build performance as a blocker. The ticket is therefore closed on the
106-pass release suite and 76 passing host tests; debug timeouts remain recorded
without claiming a successful debug run.
