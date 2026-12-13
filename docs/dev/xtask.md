# cargo xtask

| คำสั่ง | ทำอะไร |
|---|---|
| `cargo xtask footprint` | build profile `dist` ใหม่ทั้งหมด แล้วรายงาน binary size / จำนวน dependency / เวลา build เทียบเป้า |
| `cargo xtask footprint --no-clean` | เหมือนข้างบนแต่ไม่ clean (ไม่วัดเวลา build) |
| `cargo xtask check-deps` | ตรวจกฎ dependency ระหว่าง crate |
| `cargo xtask fetch-tools [--mingw]` | โหลด Xvfb / Xephyr / nasm (+ mingw-w64) ลง `.tools/` ไม่ต้องใช้ sudo; บน Windows โหลดแค่ `nasm.exe` 2.16 |
| `cargo xtask check-asm [DIR...]` | fail ถ้า openh264 ถูก build โดยไม่มี SIMD assembly (default: ทุก profile ใน `target/`) |
| `cargo xtask test-x11` | test ทั้งหมด + X11 integration test บน Xvfb ใหม่ |
| `cargo xtask perf [--scene S] [--seconds N]` | host บน Xvfb + client บน localhost, ฉาก: static typing scroll video |
| `cargo xtask perf-netem [--profile good\|wifi]` | เหมือนข้างบนใน Docker ภายใต้ `tc netem` |
| `cargo xtask dist-windows` | `zremote.exe` ไฟล์เดียว (mingw ใน `.tools/` หรือ cargo-xwin) |
| `cargo xtask screenshot DISPLAY OUT.png` | จับภาพจอ X (ตรวจ UI บน Xvfb) |

---

## รายละเอียด

- ผลลัพธ์ JSON เขียนไว้ที่ `target/reports/` (เช่น `footprint.json`)
- footprint ใช้ target dir แยก (`target/footprint`) จึงไม่ลบ build ปกติ
- ไม่ผ่านเป้า → exit code ≠ 0 (ใช้เป็น gate ได้)
- `footprint` และ `dist-windows` เรียก `check-asm` หลัง build เสมอ: ถ้า `nasm` ใช้ไม่ได้ openh264-sys2 จะ build ต่อแบบ C ล้วนเงียบๆ (เหลือแค่บรรทัด `not using any assembly` ใน `build/openh264-sys2-*/output`) encoder 1080p ช้าลง ~4 เท่า
- `NASM` ใน `.cargo/config.toml` ชี้ไป `.tools/usr/bin/nasm` (บน Windows หา `nasm.exe` เจอเอง) ตั้ง `NASM` ใน environment เองได้ แต่บน Windows ห้ามใช้ NASM 3.x: crash กับ `-fwin64 -g` (release profile มี debuginfo → nasm-rs ใส่ `-g`)
- เป้าใน `xtask/src/footprint.rs` ต้องตรงกับ [scope.md §6](../scope.md) — แก้พร้อมกันเสมอ
- จำนวน dependency = crate ที่ไม่ซ้ำใน `cargo tree -p zremote-app -e normal,build`
- RAM ของแอป = private memory (USS) **หัก** หน้าหน่วยความจำของ library GL driver (libLLVM, libgallium, …) ที่ Xvfb ต้องใช้ render ด้วย CPU; heap ที่ driver จองยังนับเป็นของแอป (ค่าที่ได้จึงสูงกว่าจริงเล็กน้อย) และแสดง RSS รวมไว้ด้วย
- perf: glass-to-glass วัดจาก marker ขาวดำ 48 bit ที่ฉากวาดไว้มุมซ้ายบน (เวลา wall clock) อ่านกลับหลัง decode — ยังไม่รวมเวลา render บนจอ client
- perf-netem: image `zremote-netem` (ubuntu:26.04 + iproute2 + xvfb) สร้างอัตโนมัติ; container รันด้วย `--cap-add NET_ADMIN`, ใส่ netem บน `lo` ด้วย root แล้วรัน harness เป็น uid ของผู้ใช้
