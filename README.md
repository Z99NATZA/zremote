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
zremote connect 123456789 --pin 123456    # client แบบไม่มีหน้าต่าง (ID หรือ IP)
```

firewall ฝั่งเครื่องที่ถูกควบคุม: เปิด **UDP 21118** (เชื่อมต่อ) และ **UDP 21119** (หาเครื่องด้วย ID ใน LAN)

เชื่อมต่อด้วย ID ข้าม internet ต้องมี rendezvous server (ใน LAN ไม่ต้อง):

```bash
zremote-server                            # บนเครื่องที่มี IP สาธารณะ (UDP 21116–21117)
export ZREMOTE_SERVER=server.example.com  # บนทุกเครื่องที่ใช้ zremote
```

Linux Wayland ต้องมี PipeWire และ xdg-desktop-portal (มีมาให้แล้วใน GNOME / KDE รุ่นใหม่)

## เอกสาร

ทุกอย่างอื่นอยู่ใน [docs/](docs/README.md)
