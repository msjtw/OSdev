# serverlib

Common interface for all microkernel servers.

- runtime
Because servers are no-std bare metal programs, this provides minimal runtime for them.

- allocator
Fixed size alloacator (uses memory allocated at link time)
