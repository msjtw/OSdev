#[path = "../../src/fs/transfer.rs"]
mod transfer;

#[derive(Default)]
struct Disk {
    bytes: [[u8; 4]; 4],
    calls: Vec<(char, u64)>,
    fail_write: Option<u64>,
}

fn write(disk: &mut Disk, offset: u64, data: &[u8]) -> Result<(), &'static str> {
    transfer::write(
        disk,
        offset,
        data,
        &mut [0; 4],
        4,
        "range",
        |disk, block, output| {
            disk.calls.push(('r', block));
            output.copy_from_slice(&disk.bytes[block as usize]);
            Ok(())
        },
        |disk, block, input| {
            disk.calls.push(('w', block));
            if disk.fail_write == Some(block) {
                return Err("I/O");
            }
            disk.bytes[block as usize].copy_from_slice(input);
            Ok(())
        },
    )
}

#[test]
fn partial_boundaries_and_full_middle_block() {
    let mut disk = Disk {
        bytes: [[9; 4]; 4],
        ..Disk::default()
    };
    write(&mut disk, 3, &[1, 2, 3, 4, 5, 6]).unwrap();
    assert_eq!(
        disk.bytes,
        [[9, 9, 9, 1], [2, 3, 4, 5], [6, 9, 9, 9], [9; 4]]
    );
    assert_eq!(
        disk.calls,
        [('r', 0), ('w', 0), ('w', 1), ('r', 2), ('w', 2)]
    );
}

#[test]
fn check_full_range_before_io_and_stop_on_failure() {
    let mut disk = Disk::default();
    assert_eq!(write(&mut disk, u64::MAX, &[]), Ok(()));
    assert_eq!(write(&mut disk, u64::MAX, &[1, 2]), Err("range"));
    assert_eq!(write(&mut disk, 15, &[1, 2]), Err("range"));
    assert!(disk.calls.is_empty());
    disk.fail_write = Some(1);
    assert_eq!(write(&mut disk, 0, &[1; 12]), Err("I/O"));
    assert_eq!(disk.calls, [('w', 0), ('w', 1)]);
    assert_eq!(disk.bytes, [[1; 4], [0; 4], [0; 4], [0; 4]]);
}

#[test]
fn io_failure_after_a_write_attempt_latches_across_operations() {
    let state = transfer::WriteState::new();
    assert_eq!(state.observe(Err::<(), _>("first read")), Err("first read"));
    assert!(!state.faulted());
    state.attempt();
    assert_eq!(state.observe(Ok::<_, ()>(())), Ok(()));
    assert_eq!(state.observe(Err::<(), _>("later I/O")), Err("later I/O"));
    state.begin();
    assert!(state.faulted());
}
