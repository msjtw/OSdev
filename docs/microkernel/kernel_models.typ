Computer needs external devices, a CPU alone has very little use if we cannnot communtacte with it.

A device driver is the software that knows how to operate a particular device or family of devices.
It translates operations such as sending a byte or reading a disk block into the commands the hardware expects, and reports when those operations complete or fail.
Drivers let the rest of the OS use a common interface without having to know which hardware is installed or how to control it.

Most modern operating systems both general purpose like Linux, Windows and RTOS like Zephyr have a monolithic design.
In a monolithic kernel, a driver compiled as part of the kernel and linked into .
In either case, it runs with kernel privileges.
A faulty driver can corrupt kernel memory or bring down the whole OS, and a malicious driver can misuse the same privileges.

A microkernel keeps core mechanisms such as scheduling, address-space protection, and interprocess communication (IPC) in the kernel.
Services such as device drivers can run as userspace processes with separate address spaces.
This limits what a driver can access.
A driver that crashes can still leave its clients without service, and a driver can misuse a device it controls.

The trade-off is that the kernel can no longer invoke a userspace driver with an ordinary function call.
A request goes through IPC, the server must get CPU time to handle it, and data may need to be copied between address spaces.

