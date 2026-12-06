"""Real-server debugger acceptance on disposable non-root media."""
import pytest
import shutil
import subprocess
from pathlib import Path
from conftest import ROOT
from blk_debug import build_symbols, run_debugger

pytestmark = pytest.mark.qemu


@pytest.fixture(scope="module")
def symbols(tmp_path_factory):
    return build_symbols(ROOT, tmp_path_factory.mktemp("blk030-symbols"))


@pytest.mark.parametrize("signal", [10, 9], ids=["caught-interruption", "caller-exit"])
def test_live_block_call_cancellation(symbols, tmp_path, rootfs_image, signal):
    obj, probe = tmp_path / "cancel.o", tmp_path / "cancel"
    subprocess.run(["clang", "--target=riscv32-unknown-none-elf", "-march=rv32ima",
                    "-mabi=ilp32", "-c", str(ROOT / "tests/user/blk_cancel.S"),
                    "-o", str(obj)], check=True)
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    host = next(line[6:] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
                if line.startswith("host: "))
    linker = Path(sysroot) / "lib/rustlib" / host / "bin/rust-lld"
    subprocess.run([str(linker), "-flavor", "gnu", "-m", "elf32lriscv", "-Ttext=0x10000",
                    "--entry=_start", str(obj), "-o", str(probe)], check=True)
    image = tmp_path / "root.ext4"
    shutil.copy2(rootfs_image, image)
    installed = subprocess.run(["debugfs", "-w", "-R", f"write {probe} /blk-cancel", str(image)],
                               check=True, capture_output=True, text=True)
    assert "Allocated inode:" in installed.stdout
    # Inject a pending signal at the call loop's interruption check, before
    # sleeping lets the server reply. Signal permission/delivery syscalls are covered
    # separately; this isolates cancellation and syscall resume/exit behavior.
    commands = """
python
class Cancel(gdb.Breakpoint):
    def stop(self):
        proc = gdb.parse_and_eval("proc")
        return (int(proc.dereference()["fs_caller"]) == 0
                and int(proc.dereference()["id"]) != 0
                and "Some" in str(proc.dereference()["ipc"]["call"]))
checkpoint = Cancel("KERNEL_WAIT_CHECKPOINT")
end
continue
python
import re
caller = gdb.parse_and_eval("proc")
pending = str(caller.dereference()["ipc"]["call"])
match = re.search(r"destination: (\\d+), id: (\\d+)", pending)
assert match, pending
destination, cancelled_id = map(int, match.groups())
base = caller - int(caller.dereference()["id"])
peer = next(base + i for i in range(32)
            if str((base + i).dereference()["pid"]).endswith("Some(%d)" % destination))
def request_ids():
    queue = peer.dereference()["ipc"]["inbox"]["requests"]
    pointer = queue["buf"]["inner"]["ptr"]["pointer"]["pointer"]
    items = pointer.cast(gdb.lookup_type("main::ipc::state::Request").pointer())
    cap = int.from_bytes(gdb.selected_inferior().read_memory(
        int(queue["buf"]["inner"]["cap"].address), 4).tobytes(), "little")
    return [int(items[(int(queue["head"]) + i) % cap]["id"]) for i in range(int(queue["len"]))]
assert cancelled_id in request_ids()
signal_field = caller.dereference()["pending_signals"]
value = int(signal_field) | (1 << (SIGNAL_NUMBER - 1))
gdb.selected_inferior().write_memory(int(signal_field.address), value.to_bytes(8, "little"))
checkpoint.delete()
class Cancelled(gdb.Breakpoint):
    def stop(self):
        return str(caller.dereference()["ipc"]["call"]).endswith("None")
cancelled = Cancelled("main::servers::uart::poll::service")
end
continue
python
assert str(caller.dereference()["ipc"]["call"]).endswith("None")
assert cancelled_id not in request_ids()
print("BLK030_LIVE_CANCELLED")
cancelled.delete()
end
"""
    commands = commands.replace("SIGNAL_NUMBER", str(signal))
    source = ROOT / "src/ipc/transport/kernel_sender.rs"
    wait_line = next(i for i, line in reversed(list(enumerate(source.read_text().splitlines(), 1)))
                     if "if proc.fs_caller == 0 && signals::has_interrupting_pending(proc)" in line)
    commands = commands.replace("KERNEL_WAIT_CHECKPOINT", f"{source}:{wait_line}")
    guest = "/blk-cancel"
    if signal == 9:
        guest += "; test \"$?\" -eq 137"
    guest += " && /bin/true && sync"
    output = run_debugger(symbols, image, commands, tmp_path / "debug", guest_command=guest)
    assert "BLK030_LIVE_CANCELLED" in output


@pytest.mark.parametrize("pending_dma", [False, True], ids=["idle-teardown", "unconsumed-dma-teardown"])
def test_raw_server_requests(symbols, tmp_path, pending_dma):
    image = tmp_path / "raw.img"
    image.write_bytes(bytes(1024 * 1024))
    commands = """
python
inferior = gdb.selected_inferior()
def word(address, size=4):
    return int.from_bytes(inferior.read_memory(address, size).tobytes(), "little")
def put(value, number):
    inferior.write_memory(int(value.address), number.to_bytes(value.type.sizeof, "little"))
def find_field(value, name, depth=0):
    if depth > 10:
        raise LookupError(name)
    for field in value.type.fields():
        if field.name == name:
            return value[name]
    for field in value.type.fields():
        if field.name is not None:
            try:
                return find_field(value[field.name], name, depth + 1)
            except (LookupError, gdb.error, TypeError):
                pass
    raise LookupError(name)
def entries(proc):
    requests = proc.dereference()["ipc"]["inbox"]["requests"]
    pointer = requests["buf"]["inner"]["ptr"]["pointer"]["pointer"]
    items = pointer.cast(gdb.lookup_type("main::ipc::state::Request").pointer())
    capacity = word(int(requests["buf"]["inner"]["cap"].address))
    return [items[(int(requests["head"]) + i) % capacity] for i in range(int(requests["len"]))]
class Receive(gdb.Breakpoint):
    def stop(self):
        proc = gdb.parse_and_eval("proc")
        for item in entries(proc):
            if int(item["message"]["operation"]) == 0x80000401:
                self.proc, self.item = proc, item
                return True
        return False
receive = Receive("main::ipc::transport::recipient::receive")
end
continue
python
blkproc = receive.proc
item = receive.item
receive.delete()
request_id = int(item["id"])
assert int(item["message"]["sender"]) == 0
assert int(item["message"]["args"][2]) == 512
assert int(item["message"]["args"][1]) == 0
# The wire message deliberately contains no kernel pointer. Inspect the owned
# Vec through debug information instead.
buffer = int(find_field(item["kernel_data"], "buf")["inner"]["ptr"]["pointer"]["pointer"])
saved = inferior.read_memory(int(item.address), item.type.sizeof).tobytes()
# Isolate this experiment from ext4 parsing: detach init's pending-call identity
# using the real server's empty Option representation. Init remains asleep.
# This deliberately controls an existing kernel-stamped request, not a public
# raw-write interface, and is NOT evidence of normal kernel-client construction.
init = blkproc - int(blkproc.dereference()["id"])
pending = init.dereference()["ipc"]["call"]
empty = blkproc.dereference()["ipc"]["call"]
inferior.write_memory(int(pending.address),
    inferior.read_memory(int(empty.address), empty.type.sizeof))
class Reply(gdb.Breakpoint):
    def stop(self):
        return (int(gdb.parse_and_eval("proc")) == int(blkproc)
                and int(gdb.parse_and_eval("id")) == request_id)
reply = Reply("main::ipc::transport::recipient::reply")
def current():
    return next(r for r in entries(blkproc) if int(r["id"]) == request_id)
def issue(operation, index=0, payload=None):
    req = current()
    inferior.write_memory(int(req.address), saved)
    req = current()
    put(req["message"]["operation"], operation)
    for i, value in enumerate([index, 0,
                               512 if operation != 0x80000403 else 0, 0, 0, 0]):
        put(req["message"]["args"][i], value)
    if payload is not None:
        inferior.write_memory(buffer, payload)
    gdb.execute("continue")
    assert int(gdb.parse_and_eval("result")) == (0 if operation == 0x80000403 else 512)
    assert int(gdb.parse_and_eval("length")) == (512 if operation == 0x80000401 else 0)
    gdb.execute("finish")
    req = current()
    assert "Completed" in str(req["state"])
    return inferior.read_memory(buffer, 512).tobytes()
pattern = bytes((i * 29 + 7) & 255 for i in range(512))
mmio = next(base for base in range(0x10001000, 0x10009000, 4096)
            if word(base) == 0x74726976 and word(base + 8) == 2)
gdb.execute("set language c")
reservation = gdb.parse_and_eval("'main::servers::blk::dma::RESERVED'")
client = gdb.parse_and_eval("'main::fs::CLIENT'")
gdb.execute("set language auto")
workspace = int(find_field(reservation, "physical_base"))
assert int(find_field(reservation, "size")) == 8192
assert int(find_field(client, "block_size")) == 512
assert int(find_field(client, "block_count")) == 2048
# repr(C) eight-descriptor queue: descriptor bytes=8*16, available bytes=4+8*2.
# Validate descriptor targets and completed ring indices below as cross-checks.
available, used = workspace + 128, workspace + 148
assert workspace % 4096 == 0
assert workspace <= available < workspace + 8192
assert workspace <= used < workspace + 8192
def submissions():
    return word(available + 2, 2)
issue(0x80000402, 17, pattern)
before_hit = submissions()
assert issue(0x80000401, 17) == pattern
assert submissions() == before_hit
issue(0x80000403)
before_clean = submissions()
issue(0x80000403)  # Explicit clean-cache flush must also complete.
assert (submissions() - before_clean) % 65536 == 1
before_miss = submissions()
assert issue(0x80000401, 18) == bytes(512)
assert (submissions() - before_miss) % 65536 == 1
assert word(used + 2, 2) == submissions()
for sector in range(32, 50):
    assert issue(0x80000401, sector) == bytes(512)
before_evicted = submissions()
assert issue(0x80000401, 17) == pattern
assert (submissions() - before_evicted) % 65536 == 1
periodic_pattern = bytes((i * 13 + 3) & 255 for i in range(512))
issue(0x80000402, 20, periodic_pattern)
before_periodic = submissions()
class Periodic(gdb.Breakpoint):
    def stop(self):
        return ((submissions() - before_periodic) % 65536 >= 2
                and word(used + 2, 2) == submissions()
                and word(workspace + 216, 2) == submissions())
periodic = Periodic("main::ipc::transport::recipient::reply")
gdb.execute("continue")
print("BLK030_PERIODIC_FLUSH_COMPLETE")
periodic.delete()
for i in range(3):
    address, length = word(workspace + i * 16, 8), word(workspace + i * 16 + 8)
    assert workspace <= address and address + length <= workspace + 8192
print("BLK030_RAW_FLUSH_COMPLETE")
reply.delete()
if EXIT_PENDING:
    assert word(workspace + 216, 2) == submissions()
    req = current()
    inferior.write_memory(int(req.address), saved)
    req = current()
    put(req["message"]["args"][0], 19)
    pending_before = submissions()
class Exit(gdb.Breakpoint):
    def stop(self):
        return int(gdb.parse_and_eval("proc")) == int(blkproc)
exit_point = Exit("main::kernel::syscall::syscall")
gdb.execute("continue")
if EXIT_PENDING:
    while submissions() == pending_before:
        gdb.execute("continue")
    assert (submissions() - word(workspace + 216, 2)) % 65536 == 1
    print("BLK030_UNCONSUMED_DMA")
frame = blkproc.dereference()["trapframe"]
while frame.type.code != gdb.TYPE_CODE_PTR:
    frame = frame[frame.type.fields()[0].name]
put(frame.dereference()["a7"], 93)
put(frame.dereference()["a0"], 0)
exit_point.delete()
class Scheduler(gdb.Breakpoint):
    def stop(self):
        return "Zombie" in str(blkproc.dereference()["state"])
scheduler = Scheduler("main::servers::uart::poll::service")
gdb.execute("continue")
print("BLK030_SERVER_EXIT", blkproc.dereference()["state"])
gdb.execute("set language c")
assert int(gdb.parse_and_eval("'main::CPU'.current")) == 0
freed = []
class Deallocate(gdb.Breakpoint):
    def stop(self):
        # Entry ABI: self, ptr, Layout { align, size }. Obtain Layout field
        # order from DWARF below rather than inspecting optimized-out locals.
        pointer = int(gdb.parse_and_eval("$a1"))
        size = int(gdb.parse_and_eval("$a3"))
        freed.append((pointer, size))
        assert pointer + size <= workspace or pointer >= workspace + 8192
        return False
layout_fields = {f.name: f.bitpos for f in gdb.lookup_type("core::alloc::layout::Layout").fields()}
assert layout_fields == {"align": 0, "size": 32}
dealloc_address = int(gdb.parse_and_eval("&'main::allocator::{impl#2}::dealloc<32>'"))
deallocate = Deallocate("*0x%x" % dealloc_address)
gdb.execute("call ((void (*)(void *))'main::process::Process::free')(%d)" % int(blkproc))
assert "Unused" in str(blkproc.dereference()["state"])
assert freed, "allocator observer did not see actual process cleanup"
assert int(find_field(reservation, "physical_base")) == workspace
assert word(int(find_field(reservation, "claimed").address), 1) == 1
print("BLK030_SERVER_FREED")
deallocate.delete()
scheduler.delete()
end
"""
    output = run_debugger(symbols, image, commands.replace("EXIT_PENDING", str(pending_dma)),
                          tmp_path / "debug")
    assert "BLK030_RAW_FLUSH_COMPLETE" in output
    assert "BLK030_PERIODIC_FLUSH_COMPLETE" in output
    assert "BLK030_SERVER_FREED" in output
    if pending_dma:
        assert "BLK030_UNCONSUMED_DMA" in output
    data = image.read_bytes()
    pattern = bytes((i * 29 + 7) & 255 for i in range(512))
    assert data[17 * 512:18 * 512] == pattern
    assert data[:17 * 512] == bytes(17 * 512)
    assert data[18 * 512:20 * 512] == bytes(2 * 512)
    assert data[20 * 512:21 * 512] == bytes((i * 13 + 3) & 255 for i in range(512))
    assert data[21 * 512:] == bytes(len(data) - 21 * 512)
