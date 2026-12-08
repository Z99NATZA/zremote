# Dev setup

## สรุป

```bash
# Rust — version มาจาก rust-toolchain.toml อัตโนมัติ
cargo build && cargo test

# เครื่องมือทดสอบ (Ubuntu 26.04)
sudo apt install qemu-system-x86 quickemu xvfb xserver-xephyr clang lld mingw-w64 \
                 wine64 sway xdg-desktop-portal-wlr
cargo install cargo-xwin
```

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
| Build `.exe` | `cargo-xwin` + `clang` + `lld` | ครั้งแรกจะโหลด Windows SDK (ต้องยอมรับ license ของ Microsoft) สำรอง: `mingw-w64` + target `x86_64-pc-windows-gnu` |
| X11 | `Xvfb :99 -screen 0 1920x1080x24` | automated test (`DISPLAY=:99`) |
| X11 แบบเห็นหน้าจอ | `Xephyr :98 -screen 1920x1080` | เปิดเป็นหน้าต่าง |
| Wayland (GNOME) | `mutter --headless --virtual-monitor 1920x1080` + portal ใน D-Bus session แยก | ยังไม่ได้ยืนยันว่าใช้กับ automated test ได้ |
| Wayland (wlroots) | `WLR_BACKENDS=headless sway` + `xdg-desktop-portal-wlr` | |
| หลายเครื่อง + NAT | `ip netns` + `iptables` | ต้องใช้ sudo |
| คุณภาพ network | `tc qdisc ... netem` | |

### ข้อจำกัด

- VM ไม่มี GPU จริง → ตัวเลข perf ของ Windows จาก VM แย่กว่าเครื่องจริง (รายงานแยกเสมอ)
- ทดสอบข้าม internet จริงต้องมี VPS
