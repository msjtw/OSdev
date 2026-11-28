fn main() {
    for path in [
        "../driver_uart/src",
        "../driver_blk/src",
        "../driver_blk/Cargo.toml",
        "../driver_blk/Cargo.lock",
        "../driver_blk/build.sh",
        "../driver_uart/Cargo.toml",
        "../driver_uart/Cargo.lock",
        "../driver_uart/build.sh",
        "../driver_tty/src",
        "../driver_tty/Cargo.toml",
        "../driver_tty/Cargo.lock",
        "../driver_tty/build.sh",
        "../serverlib/src",
        "../serverlib/Cargo.toml",
        "../serverlib/linker/server.ld",
        "rvem_layout.ld",
    ] {
        println!("cargo:rerun-if-changed={path}");
    }
    println!("cargo:rerun-if-env-changed=UART_HEAP_SIZE");
    println!("cargo:rerun-if-env-changed=TTY_HEAP_SIZE");
    println!("cargo:rerun-if-env-changed=BLK_HEAP_SIZE");
    for server in ["driver_uart", "driver_tty", "driver_blk"] {
        let status = std::process::Command::new("sh")
            .arg(format!("../{server}/build.sh"))
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .status()
            .expect("failed to run server build");
        assert!(status.success(), "{server} build failed");
    }
}
