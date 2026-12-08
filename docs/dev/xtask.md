# cargo xtask

| คำสั่ง | ทำอะไร |
|---|---|
| `cargo xtask footprint` | build profile `dist` ใหม่ทั้งหมด แล้วรายงาน binary size / จำนวน dependency / เวลา build เทียบเป้า |
| `cargo xtask footprint --no-clean` | เหมือนข้างบนแต่ไม่ clean (ไม่วัดเวลา build) |
| `cargo xtask check-deps` | ตรวจกฎ dependency ระหว่าง crate ([architecture.md](../architecture.md)) |
| `cargo xtask dist-windows` | cross-compile `zremote.exe` ด้วย `cargo-xwin` |
| `cargo xtask perf` | latency benchmark (Phase 1) |

---

## รายละเอียด

- ผลลัพธ์ JSON เขียนไว้ที่ `target/reports/` (เช่น `footprint.json`)
- footprint ใช้ target dir แยก (`target/footprint`) จึงไม่ลบ build ปกติ
- ไม่ผ่านเป้า → exit code ≠ 0 (ใช้เป็น gate ได้)
- เป้าใน `xtask/src/footprint.rs` ต้องตรงกับ [scope.md §6](../scope.md) — แก้พร้อมกันเสมอ
- จำนวน dependency = crate ที่ไม่ซ้ำใน `cargo tree -p zremote-app -e normal,build`
