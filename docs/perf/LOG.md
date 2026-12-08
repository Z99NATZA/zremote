# Perf / Footprint log

## ล่าสุด

| ตัวชี้วัด | เป้า | ล่าสุด | สถานะ |
|---|---|---|---|
| binary size (Linux, dist) | ≤ 15 MB | 0.44 MB | ✅ |
| dependencies (zremote-app) | ≤ 250 | 32 | ✅ |
| clean dist build | ≤ 180 s | 6 s | ✅ |
| glass-to-glass, CPU, RAM, startup | ดู [scope.md](../scope.md) | — | Phase 1 |

---

## บันทึกทุกรอบ

รูปแบบ: วันที่ · Phase · เครื่อง · สิ่งที่เปลี่ยน · ตัวเลขก่อน → หลัง · เก็บ / ถอยกลับ

### 2026-12-08 · Phase 0 · baseline

- เครื่อง: Ryzen 5 5600, Ubuntu 26.04, Rust 1.97.1
- สิ่งที่มี: workspace + proto + trait (ยังไม่มี UI / codec / network)
- binary 0.44 MB, 32 crates, clean dist build 6 s
- หมายเหตุ: ตัวเลขนี้คือพื้นฐานก่อนเพิ่ม egui / openh264 / quinn — คาดว่า Phase 1 จะขึ้นไปราว 6–10 MB
