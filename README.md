# zremote

Remote desktop (ดูจอ + ควบคุม) สำหรับ Linux และ Windows เขียนด้วย Rust

## Build

ต้องมี Rust (`rustup`) — version ถูก pin ไว้ใน `rust-toolchain.toml`

```bash
cargo build --release            # → target/release/zremote
```

Windows `.exe` (cross-compile จาก Linux ได้ ไม่ต้องใช้ sudo):

```bash
cargo xtask fetch-tools --mingw  # ครั้งแรกครั้งเดียว
cargo xtask dist-windows         # → target/x86_64-pc-windows-gnu/dist/zremote.exe
```

## Run

```bash
zremote                                   # เปิดแอป
zremote host [--pin 123456]               # host แบบไม่มีหน้าต่าง
zremote connect 192.168.1.20 --pin 123456 # client แบบไม่มีหน้าต่าง
```

เชื่อมต่อด้วย ID ผ่าน internet ต้องมี rendezvous server:

```bash
zremote-server                            # บนเครื่องที่มี IP สาธารณะ (UDP 21116–21117)
export ZREMOTE_SERVER=server.example.com  # บนทุกเครื่องที่ใช้ zremote
```

Linux Wayland ต้องมี PipeWire และ xdg-desktop-portal (มีมาให้แล้วใน GNOME / KDE รุ่นใหม่)

## เอกสาร

ทุกอย่างอื่นอยู่ใน [docs/](docs/README.md)
