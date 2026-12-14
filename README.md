# zremote

Remote desktop (ดูจอ + ควบคุม) สำหรับ Linux และ Windows เขียนด้วย Rust

## Download

[![release](https://img.shields.io/github/v/release/Z99NATZA/zremote)](https://github.com/Z99NATZA/zremote/releases/latest)

**Windows:** [zremote.exe](https://github.com/Z99NATZA/zremote/releases/latest/download/zremote.exe) — ไฟล์เดียว ไม่ต้องติดตั้ง

Windows อาจเตือน "Windows protected your PC" เพราะไฟล์ยังไม่ได้ sign → กด **More info** → **Run anyway**

## Build

ต้องมี Rust (`rustup`) — version ถูก pin ไว้ใน `rust-toolchain.toml`

```bash
cargo build --release            # → target/release/zremote
```

Build บน Windows เอง: ต้องมี `nasm` สำหรับ SIMD ของ openh264 (ไม่มี → encoder ช้าลง ~4 เท่า)

```powershell
cargo xtask fetch-tools          # ครั้งแรกครั้งเดียว: nasm 2.16 → .tools\usr\bin\nasm.exe
cargo build --release            # → target\release\zremote.exe
cargo xtask check-asm            # ตรวจว่า openh264 ได้ assembly จริง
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

เชื่อมต่อด้วย ID ผ่าน internet ใช้ rendezvous server ที่ฝังมาใน binary แล้ว ไม่ต้องตั้งค่า (เปลี่ยน server: ดู [docs/server.md](docs/server.md))

Linux Wayland ต้องมี PipeWire และ xdg-desktop-portal (มีมาให้แล้วใน GNOME / KDE รุ่นใหม่)

## เอกสาร

ทุกอย่างอื่นอยู่ใน [docs/](docs/README.md)
