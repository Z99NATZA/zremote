# zremote

Remote desktop (ดูจอ + ควบคุม) สำหรับ Linux และ Windows เขียนด้วย Rust

## Build & Run

ต้องมี Rust (`rustup`) — version ถูก pin ไว้ใน `rust-toolchain.toml`

```bash
cargo build --release
./target/release/zremote --version
```

Build `.exe` สำหรับ Windows (จาก Linux):

```bash
cargo install cargo-xwin
cargo xtask dist-windows
# → target/x86_64-pc-windows-msvc/dist/zremote.exe
```

## เอกสาร

ทุกอย่างอื่นอยู่ใน [docs/](docs/README.md)
