#![no_std]
#![no_main]
use blk_driver::{
    dma::{DEFAULT_BOUNCE_CAPACITY, Layout, Region},
    service::{Service, finish},
    virtio::transport::Mmio,
    virtio_blk::VirtioBlk,
};
use serverlib::{error::Error, ipc::{self, transport}, runtime::{self, Args}, syscall};
serverlib::entry!(run);
fn run(args: Args) -> ! {
    if args.len() != 5 {
        syscall::exit(runtime::EXIT_USAGE);
    }
    let mut values = [0; 4];
    for (i, value) in values.iter_mut().enumerate() {
        *value = args
            .parse_usize(i + 1)
            .unwrap_or_else(|_| syscall::exit(runtime::EXIT_USAGE));
    }
    if values[0] == 0 || values[0] % 4096 != 0 || values[0].checked_add(4096).is_none() {
        syscall::exit(runtime::EXIT_USAGE);
    }
    let layout = Layout::new(DEFAULT_BOUNCE_CAPACITY).unwrap();
    let region = Region::new(values[1], values[2], values[3], layout)
        .unwrap_or_else(|| syscall::exit(runtime::EXIT_USAGE));
    if (values[0] < region.virtual_base + region.size && values[0] + 4096 > region.virtual_base)
        || (values[0] < region.physical_base + region.size
            && values[0] + 4096 > region.physical_base)
    {
        syscall::exit(runtime::EXIT_USAGE);
    }
    let mut device = unsafe { VirtioBlk::<Mmio, 8>::from_workspace(values[0], region) }
        .unwrap_or_else(|_| syscall::exit(runtime::EXIT_FAILURE));
    device
        .init()
        .unwrap_or_else(|_| syscall::exit(runtime::EXIT_FAILURE));
    let mut service = Service::new(device).unwrap_or_else(|_| syscall::exit(runtime::EXIT_FAILURE));
    loop {
        let request = match transport::receive_event() {
            Ok(ipc::Event::Request(request)) => request,
            Ok(ipc::Event::Completion { .. }) => syscall::exit(runtime::EXIT_FAILURE),
            Err(Error::EINTR) => continue,
            Err(_) => syscall::exit(runtime::EXIT_FAILURE),
        };
        if let Err(error) = service.accept(request, transport::read_payload, transport::reply) {
            if finish(&mut transport::reply, request.id, Err(error), None).is_err() {
                syscall::exit(runtime::EXIT_FAILURE);
            }
        }
        if service.progress(transport::reply).is_err() {
            syscall::exit(runtime::EXIT_FAILURE);
        }
    }
}
