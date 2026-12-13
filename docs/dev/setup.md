# Dev setup

## สรุป

```bash
cargo build && cargo test          # Rust version มาจาก rust-toolchain.toml
cargo xtask fetch-tools --mingw    # Xvfb, Xephyr, nasm, mingw-w64 → .tools/ (ไม่ต้องใช้ sudo)
cargo xtask test-x11               # test ทั้งหมดรวม X11 บน Xvfb
cargo xtask perf                   # วัดผลเทียบเป้า
```

บน Windows: `cargo xtask fetch-tools` โหลดแค่ `nasm.exe` (จำเป็นสำหรับ encoder) แล้วรัน `cargo xtask check-asm` หลัง build

ไม่มีเครื่องมือไหนต้องติดตั้งด้วย sudo: `.tools/` คือไฟล์จาก `apt-get download` ที่แตกไว้ในโปรเจกต์ (อยู่ใน `.gitignore`)

---

## รายละเอียด

### เครื่องอ้างอิง

Ubuntu 26.04, GNOME 50 (Wayland), Ryzen 5 5600 (12 threads), RAM 30 GB, KVM

> Ubuntu 26.04 / GNOME 50 ไม่มี X11 session ให้เลือกตอน login → ทดสอบ X11 ด้วย Xvfb / Xephyr

### Environment จำลอง

| จำลอง | เครื่องมือ | หมายเหตุ |
|---|---|---|
| เครื่อง Windows | `quickemu` + KVM | `quickget windows 11` แล้ว `quickemu --vm windows-11.conf` ใช้ disk ~64 GB เก็บไว้ใน `vm/` (อยู่ใน `.gitignore`) |
| ทดสอบ `.exe` เร็วๆ | `wine64` | เช็คแค่ว่าเปิดได้ — **ห้ามใช้วัด perf** |
| Build `.exe` | mingw-w64 ใน `.tools/` (`cargo xtask fetch-tools --mingw` → `cargo xtask dist-windows`) | ทางเลือก: `cargo-xwin` + `clang` + `lld` (target MSVC, ต้องยอมรับ license Windows SDK) |
| X11 | `Xvfb :99 -screen 0 1920x1080x24` | automated test (`DISPLAY=:99`) |
| X11 แบบเห็นหน้าจอ | `Xephyr :98 -screen 1920x1080` | เปิดเป็นหน้าต่าง |
| Wayland (GNOME) | `mutter --headless --virtual-monitor 1920x1080` + portal ใน D-Bus session แยก | ยังไม่ได้ยืนยันว่าใช้กับ automated test ได้ |
| Wayland (wlroots) | `WLR_BACKENDS=headless sway` + `xdg-desktop-portal-wlr` | |
| หลายเครื่อง + NAT | `ip netns` + `iptables` | ต้องใช้ sudo |
| คุณภาพ network | Docker + `tc netem` (`cargo xtask perf-netem`) | Ubuntu 26.04 ปิด user namespace แบบไม่ใช้ root จึงใช้ `unshare`/`ip netns` ไม่ได้ |
| Wayland capture | PipeWire node ทดสอบ: `pw-cli -m create-node adapter '{ factory.name=videotestsrc library.name=videotestsrc/libspa-videotestsrc node.name=zremote-test-src media.class=Video/Source }'` แล้ว `ZREMOTE_PW_NODE=<id> cargo test -p zremote-capture --test pipewire` | node หายเมื่อปิด pw-cli |

### ข้อจำกัด

- VM ไม่มี GPU จริง → ตัวเลข perf ของ Windows จาก VM แย่กว่าเครื่องจริง (รายงานแยกเสมอ)
- ทดสอบข้าม internet จริงต้องมี VPS
- Wayland portal บน GNOME ต้องมีคนกด "อนุญาต" ครั้งแรก → automated test ทำได้แค่ส่วน PipeWire
- winit ใน Xvfb ไม่ได้ keyboard focus เอง (ไม่มี window manager) → test ที่ส่งคีย์ต้อง `XSetInputFocus` ก่อน
