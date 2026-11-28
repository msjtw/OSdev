"""Read the running kernel's configured peers; EPERM is not service discovery."""
import re
import subprocess


def read_roles(binary, socket):
    script = """
def find(value, name, depth=0):
    if depth > 12: raise LookupError(name)
    for field in value.type.fields():
        if field.name == name: return value[name]
    for field in value.type.fields():
        if field.name is not None:
            try: return find(value[field.name], name, depth + 1)
            except (LookupError, gdb.error, TypeError): pass
    raise LookupError(name)
kernel = gdb.parse_and_eval("'main::KERNEL'")
uart = find(find(kernel, "uart_poll"), "destination")
tty = find(kernel, "tty_pid")
print("BOOT_UART=" + str(uart))
print("BOOT_TTY=" + str(tty))
"""
    result = subprocess.run(
        ["gdb", "--batch", "-nx", str(binary), "-ex", "set language c",
         "-ex", f"target remote {socket}", "-ex", "python exec(" + repr(script) + ")",
         "-ex", "detach"],
        text=True, capture_output=True, timeout=20, check=True,
    )
    values = []
    for name in ("UART", "TTY"):
        match = re.search(rf"BOOT_{name}=.*Some(?:\((\d+)\)|\s*=\s*\{{__0\s*=\s*(\d+)\}})",
                          result.stdout)
        assert match, result.stdout + result.stderr
        values.append(int(match[1] or match[2]))
    assert all(pid > 1 for pid in values) and values[0] != values[1]
    return values
