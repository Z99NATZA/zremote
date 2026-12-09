# zremote — Scope & ข้อตกลง

> เอกสารนี้คือ "สัญญา" ของโปรเจกต์ ใช้เตือนระหว่างทำ ถ้าจะเปลี่ยนข้อไหน ให้แก้ที่นี่ก่อนแล้วค่อยแก้โค้ด
> อัปเดตล่าสุด: 2026-12-08 · สถานะ: Phase 0–3 เสร็จ (ดู §14 สิ่งที่ยังไม่ได้ทดสอบ, §15 สิ่งที่เปลี่ยนจากแผน)

## สรุป

- ทำแค่ **ดูจอ + ควบคุม** remote — Linux (X11 + Wayland) และ Windows, ผ่าน LAN และ internet
- เป้าหลัก: glass-to-glass ใน LAN **p50 ≤ 40 ms**, 1080p30, binary **≤ 15 MB**
- ไม่ถึงเป้า = ยังไม่จบ phase → วัด, แก้, วัดซ้ำ — **ห้ามลดเป้าเงียบๆ**
- ขัดกันเมื่อไหร่: latency > stability > RAM/CPU > binary size > build time
- iOS / ส่งไฟล์ / clipboard / Windows Service = นอก scope

---

## 1. เป้าหมายของโปรเจกต์

แอป desktop แนว AnyDesk เขียนด้วย Rust ทำได้ **2 อย่างเท่านั้นในตอนนี้**: เห็นหน้าจอเครื่องอื่น และควบคุมเมาส์/คีย์บอร์ดของเครื่องนั้น

- เป็น binary ไฟล์เดียว (`zremote` / `zremote.exe`) ใช้ได้ทั้งเป็น **host** (เครื่องที่ถูกคุม) และ **client** (เครื่องที่คุม)
- ควบคุมข้าม OS ได้ทุกทิศ: Linux ↔ Windows, Linux ↔ Linux, Windows ↔ Windows

### อยู่ใน scope
- [x] ส่งภาพจอหลักแบบ real-time (H.264)
- [x] ควบคุมเมาส์ (ขยับ, คลิก, scroll) และคีย์บอร์ด
- [x] ยืนยันตัวตนด้วยรหัสผ่าน/PIN และเข้ารหัสทุกการเชื่อมต่อ
- [x] ต่อผ่าน LAN ด้วย IP:port
- [x] ต่อผ่านอินเทอร์เน็ตด้วย ID (มี server กลาง: rendezvous + hole punching + relay)
- [x] Linux host รองรับ **ทั้ง X11 และ Wayland**
- [x] ID ถาวรของเครื่อง (ใช้ได้ทั้ง LAN และ internet), จำเครื่องที่เคยต่อ, remote กลับโดยไม่ใช้ PIN (เพิ่ม 2026-12-09 — [devices.md](devices.md))

### นอก scope (ยังไม่ทำ อย่าเผลอทำ)
- ส่งไฟล์, clipboard, เสียง, chat, หลายจอ, บันทึก session
- รันเป็น service / เปิดเองตอนบูต / รหัสผ่านถาวร (ทำให้คุมหน้า UAC, หน้า login, Ctrl+Alt+Del ไม่ได้) — เครื่องที่จำไว้ต่อได้โดยไม่ใช้ PIN แต่แอปต้องเปิดอยู่
- หน้าต่างให้ปลายทางกดอนุญาต keyboard/mouse (วางแผนไว้รอบถัดไป)
- iOS / Android / macOS
- Hardware encoder (แค่**เตรียม trait ไว้**ให้เสียบทีหลัง)

---

## 2. Platform

| Platform | สถานะ | หมายเหตุ |
|---|---|---|
| Linux X11 | Phase 1 | ทดสอบด้วย Xvfb/Xephyr เพราะ Ubuntu 26.04 ไม่มี X11 session ให้เลือกตอน login แล้ว |
| Windows 10/11 | Phase 1 | cross-compile จาก Linux ด้วย `cargo-xwin` ทดสอบใน KVM VM |
| Linux Wayland | Phase 2 | ต้องผ่าน xdg-desktop-portal (ScreenCast + RemoteDesktop) เก็บ restore token ไว้ให้ขออนุญาตแค่ครั้งแรก |
| iOS | ข้ามไปก่อน | **iOS เป็นได้แค่ client** เพราะ Apple ไม่ให้เครื่องอื่นคุม จึงต้องเก็บโค้ดฝั่ง client ไว้ใน crate ที่ใช้ซ้ำได้ |

---

## 3. สถาปัตยกรรม

```
[Host]  capture → แปลงสี → encode H.264 ─┐                ┌→ decode → render [Client]
                                          ├── QUIC (TLS) ──┤
[Host]  inject input ←────────────────────┘                └── mouse/keyboard events
```

### โครง workspace (`crates/` ระดับเดียว)

| Crate | หน้าที่ |
|---|---|
| `zremote-proto` | ข้อความที่ส่งระหว่างเครื่อง, keycode กลาง, type ของเฟรม **ห้ามมีโค้ดเฉพาะ OS** |
| `zremote-codec` | trait encoder/decoder + openh264 |
| `zremote-net` | QUIC, ยืนยันตัวตน, session |
| `zremote-capture` | จับภาพจอ (แยกไฟล์ windows / x11 / wayland) |
| `zremote-input` | สั่งเมาส์/คีย์บอร์ด (แยกไฟล์ตาม OS) |
| `zremote-host` | ฝั่งถูกคุม: capture → encode → send, รับ input → inject |
| `zremote-client` | ฝั่งคุม: รับ → decode, ส่ง input (**iOS จะใช้ซ้ำ**) |
| `zremote-portal` | (Linux) session xdg-desktop-portal ที่ capture + input ใช้ร่วมกัน |
| `zremote-app` | UI winit + egui_glow → `zremote` / `zremote.exe` |
| `zremote-server` | ID + hole punching + relay |
| `xtask` | `cargo xtask perf`, `cargo xtask footprint`, `cargo xtask dist-windows` |

### กฎลำดับการพึ่งพา
- `proto` อยู่ล่างสุด
- `host` กับ `client` **ห้ามเรียกใช้กันเอง** ถ้าต้องใช้อะไรร่วมกันให้ย้ายลง crate ที่ต่ำกว่า
- มีแค่ `app` ที่รู้จัก UI
- โค้ดเฉพาะ OS ซ่อนไว้หลัง trait + `#[cfg(...)]` และ dependency เฉพาะ OS ใส่ใน `[target.'cfg(...)'.dependencies]`

### ข้อตกลงในโค้ด
- dependency ระบุเวอร์ชันที่ `[workspace.dependencies]` ที่เดียว
- crate ที่เป็น library ใช้ `thiserror` ส่วน `app` และ `xtask` ใช้ `anyhow`
- log ด้วย `tracing`
- งานหนัก (capture/encode/decode) อยู่บน thread ปกติ **ไม่ใช่ใน async** ให้ tokio ดูแลแค่เครือข่าย

---

## 4. กฎการทำงานข้าม OS (ห้ามลืม)

1. **คีย์บอร์ดส่งเป็น "ตำแหน่งปุ่ม"** (USB HID usage) ไม่ใช่ตัวอักษร และไม่ใช่รหัสของ OS ใด OS หนึ่ง ฝั่ง host แปลงกลับเป็นรหัสของตัวเอง ทำให้ภาษาไทย/อังกฤษเป็นไปตาม layout ของเครื่อง host
2. **ตำแหน่งเมาส์เป็นสัดส่วน** (`u16` 0–65535 ของความกว้างและความสูงจอ) ไม่ใช่พิกเซล
3. **Scroll ใช้หน่วย 1/120 ของหนึ่งจังหวะล้อ** (มาตรฐาน `WHEEL_DELTA` ของ Windows) Linux แปลงเอง
4. **ปุ่ม Win = Super** ส่วนปุ่มที่ OS ฝั่ง client ดักไว้ก่อน (Alt+Tab, Win) ต้องดักในหน้าต่าง client แล้วส่งต่อ
5. **Ctrl+Alt+Del ส่งไป Windows ไม่ได้** (ต้องใช้ Service ซึ่งอยู่นอก scope)
6. **เวลาในข้อความเป็น µs ของนาฬิกา monotonic ฝั่ง host** ฝั่ง client ประมาณ offset ด้วย Ping/Pong

---

## 5. เป้า Performance (Phase 1: 1080p, CPU encode)

> **ห้ามลดเป้าเงียบๆ** ถ้าเป้าไหนติดข้อจำกัดจริง ให้รายงานพร้อมตัวเลขและทางเลือก แล้วให้เจ้าของโปรเจกต์ตัดสินใจ

### ความหน่วงและความลื่น
| ตัวชี้วัด | เป้า | Stretch |
|---|---|---|
| Glass-to-glass ใน LAN p50 / p95 | ≤ 40 / ≤ 60 ms | ≤ 25 / ≤ 40 ms |
| Input: client กด → host ทำงาน (ไม่รวมเวลาในเครือข่าย) | ≤ 5 ms | ≤ 2 ms |
| FPS ที่ 1080p | คงที่ ≥ 29 | 60 (เมื่อมี HW encoder) |
| ความไม่สม่ำเสมอของเฟรม p95 | ≤ 8 ms | ≤ 4 ms |
| ต่อสำเร็จใน LAN | ≤ 1 s | ≤ 300 ms |

### งบเวลาแต่ละขั้น (รวม 40 ms)
| capture | แปลงสี | encode | network (LAN) | decode | render |
|---|---|---|---|---|---|
| ≤ 5 | ≤ 3 | ≤ 12 | ≤ 5 | ≤ 8 | ≤ 4 ms |

### ทรัพยากร
| ตัวชี้วัด | เป้า |
|---|---|
| CPU host ขณะจอนิ่ง | ≤ 2% |
| CPU host ขณะใช้งานทั่วไป 1080p30 (4 core) | ≤ 20% |
| Bandwidth จอนิ่ง / งานออฟฟิศ / วิดีโอ | ≤ 50 kbps / ≤ 3 Mbps / ≤ 8 Mbps |

### ความเสถียร
| ตัวชี้วัด | เป้า |
|---|---|
| Packet loss 2% | ยังใช้งานได้ ภาพไม่ค้างเกิน 200 ms |
| เน็ตหลุด 1 s | ภาพกลับมาภายใน 500 ms |
| Soak test 8 ชั่วโมง | ไม่แครช และ RAM โตไม่เกิน 10% |

---

## 6. เป้า Footprint (น้ำหนักของแอป)

| ตัวชี้วัด | เป้า | Stretch |
|---|---|---|
| ขนาด binary (profile `dist`) | ≤ 15 MB | ≤ 10 MB |
| ไฟล์ที่ต้องแจก | ไฟล์เดียว ไม่ต้องติดตั้ง ไม่ต้องลง VC++ Runtime | |
| เปิดแอปจนเห็นหน้าต่าง | ≤ 500 ms | ≤ 200 ms |
| RAM เปิดแอปเฉยๆ / ขณะเชื่อมต่อ | ≤ 50 MB / ≤ 150 MB | ≤ 30 / ≤ 100 MB |
| CPU เปิดแอปเฉยๆ | ~0% (UI วาดใหม่เฉพาะเมื่อมีเหตุการณ์) | |
| จำนวน dependency (crate) ของ `zremote-app` | ≤ 250 | ≤ 180 |
| Build release ใหม่ทั้งหมด | ≤ 3 นาที | |
| Build ระหว่างพัฒนาหลังแก้โค้ด | ≤ 10 s | |

### สิ่งที่เลือกไว้เพื่อให้สมดุลกับ perf
- Render ใช้ **glow (OpenGL)** ไม่ใช้ wgpu (ประหยัด 5–8 MB) โดยซ่อนไว้หลัง trait เผื่อต้องสลับกลับ
- HW encoder และ PipeWire **โหลดตอนรัน (dlopen)** binary จะได้ไม่ใหญ่ และเครื่องที่ไม่มีก็ยังเปิดได้
- LTO fat + codegen-units=1 + strip ใช้เฉพาะ profile `dist` ระหว่างพัฒนาใช้ dev ที่ optimize แค่ dependency
- Buffer pool จำกัดไว้ 3 เฟรม (~25 MB ที่ 1080p)
- Tracy และเครื่องมือ profile เปิดผ่าน feature flag เท่านั้น
- **ด่านกันบวม:** การแก้ครั้งเดียวที่ทำให้ binary ใหญ่ขึ้นเกิน 1 MB หรือเพิ่ม dependency เกิน 20 crate ต้องบันทึกเหตุผลไว้ใน `docs/perf/LOG.md`

---

## 7. ลำดับความสำคัญเมื่อเป้าขัดกัน

1. ความหน่วงและความลื่น
2. ความเสถียร
3. RAM และ CPU
4. ขนาด binary
5. เวลา build

ถ้าจะชนเพดานข้อไหน (เช่นขนาดเกิน 15 MB) **ต้องรายงานให้ตัดสินใจ ห้ามเลือกเอง**

---

## 8. วิธีวัดและรอบการปรับ

### เครื่องมือวัด
- `cargo xtask footprint`: ขนาด binary, จำนวน dependency, เวลา build
- `cargo xtask perf`: รัน host + client อัตโนมัติ ออกผลเป็นตารางและ JSON (ทำใน Phase 1)
- **Glass-to-glass อัตโนมัติ:** host ฝัง timestamp เป็นบล็อกพิกเซลไว้ในภาพ แล้ว client อ่านกลับหลัง decode
- **เนื้อหาบนจอ 4 แบบ:** จอนิ่ง, พิมพ์ใน editor, scroll เว็บ, วิดีโอเต็มจอ
- **เน็ต 4 แบบ** (`tc netem` ใน Docker):
  - LAN
  - เน็ตดี: ping 20 ms, loss 0.1%
  - Wi-Fi แย่: ping 50 ms, jitter 30 ms, loss 2%
  - ท่อแคบ: ping 40 ms, 3 Mbit
- Tracy, `cargo flamegraph`, `criterion`, `cargo bloat`, `cargo build --timings`, `cargo deny`

### รอบการปรับ (ไม่ใช่ทำครั้งเดียวจบ)
```
วัด baseline → เทียบเป้า → เลือกขั้นที่ห่างเป้ามากที่สุด
     ↑                              ↓
  บันทึกผล ← วัดซ้ำ ← แก้ทีละจุด (ถ้าไม่ดีขึ้น ถอยกลับ)
```
- ทุกการแก้บันทึกไว้ใน `docs/perf/LOG.md`: ลองอะไร, ตัวเลขก่อน/หลัง, เก็บไว้หรือถอยกลับ
- **กันถอยหลัง:** ค่า p95 แย่ลงเกิน 10% = fail
- ทุกรายงานต้องระบุเครื่องที่ใช้วัด และ**แยกตัวเลขจาก VM ออกจากเครื่องจริง**

### รูปแบบรายงานทุกรอบ
```
Perf Report — รอบที่ N (เครื่อง: ..., เน็ต: ..., จอ: ...)
ตัวชี้วัด         เป้า       ล่าสุด    สถานะ
...
แก้ในรอบนี้: ...
รอบถัดไป: ...
```

---

## 9. Phase และเงื่อนไขการผ่าน

> **ทุก Phase ต้องผ่านเป้า perf และ footprint ที่เกี่ยวข้องก่อนไปต่อ**

| Phase | งาน | เงื่อนไขผ่าน |
|---|---|---|
| **0** | workspace, `proto`, trait ของ capture/input/codec, ระบบวัด footprint, git init | build/test/clippy ผ่าน, รายงาน footprint ได้ |
| **1** | Host บน X11 + Windows, client ทั้งสอง OS, ต่อผ่าน LAN ด้วย IP:port + รหัสผ่าน, `cargo xtask perf` | เป้า perf ใน LAN ครบ (Xvfb + VM), footprint ครบ, ทดสอบข้าม OS ทั้งสองทิศ |
| **2** | Host บน Wayland (portal + restore token) | เป้าเดียวกับ Phase 1 บน Wayland, ขออนุญาตแค่ครั้งแรก |
| **3** | `zremote-server`: ID, hole punching, relay, กัน brute force | ผ่านการทดสอบ NAT ใน netns, loss 2% ยังใช้ได้, relay อ่านข้อมูลไม่ได้ (E2E) |

---

## 10. สภาพแวดล้อมการทดสอบ (มีเครื่อง Linux เครื่องเดียว)

**เครื่องอ้างอิง:** Ubuntu 26.04, GNOME 50 (Wayland), Ryzen 5 5600 (12 threads), RAM 30 GB, มี KVM

| จำลองอะไร | เครื่องมือ |
|---|---|
| เครื่อง Windows | `quickemu` + `qemu-system-x86` (KVM) → `quickget windows 11` |
| ทดสอบ .exe แบบเร็ว | `wine64` (เช็คว่าเปิดได้เท่านั้น ห้ามใช้วัด perf) |
| Build .exe | `cargo-xwin` + `clang` + `lld` (สำรองด้วย `mingw-w64`) |
| จอ X11 | `xvfb` (automated test), `xserver-xephyr` (มองเห็นได้) |
| จอ Wayland | `mutter --headless --virtual-monitor` + portal ใน D-Bus session แยก, `sway` headless + `xdg-desktop-portal-wlr` |
| หลายเครื่องและ NAT | `ip netns` + `iptables` |
| คุณภาพเน็ต | `tc netem` |

### ข้อจำกัดที่ต้องจำ
- VM ไม่มี GPU จริง ตัวเลข perf ของ Windows จาก VM จะ**แย่กว่าเครื่องจริง**
- ทดสอบข้ามอินเทอร์เน็ตจริงต้องมี VPS (ยังไม่ได้ตัดสินใจ)
- ยังไม่ได้ลองว่า mutter headless + portal ใช้กับ automated test ได้จริง ถ้าไม่ได้ให้ถอยไปทดสอบบน session จริง

---

## 11. ทีม (แบบผสม)

| ตำแหน่ง | ใคร | ดูแล | เป้า |
|---|---|---|---|
| Lead / Architect | Claude (main) | `proto`, trait, `host`, `client`, `app`, รวมโค้ด, รายงาน perf | interface นิ่งก่อนแยกงาน, ทุก Phase ผ่านเป้า |
| Windows Platform | agent (Phase 1) | DXGI capture, `SendInput` | capture ≤ 5 ms, input ≤ 2 ms, test ผ่านใน VM |
| Linux Platform | agent (Phase 1–2) | X11 แล้วต่อด้วย Wayland | ตัวเลขเดียวกันบน Xvfb / mutter headless |
| Media | agent (Phase 1) | codec, แปลงสีด้วย SIMD, render glow | encode ≤ 12, decode ≤ 8, render ≤ 4 ms |
| Network | agent (Phase 3) | `net`, `zremote-server` | ต่อติด ≤ 1 s, loss 2% ยังใช้ได้ |
| Reviewer / QA | agent ทุกครั้งที่จะปิด Phase | review + รันวัดแบบอิสระ (ไม่เขียน feature) | จับบั๊กและการถอยหลังของ perf ก่อนผ่าน Phase |

**กติกา:**
- Phase 0 Lead ทำคนเดียว
- แยก agent ได้ก็ต่อเมื่อ trait นิ่งแล้วเท่านั้น
- agent แต่ละตัวทำงานใน git worktree แยก
- ทำขนานกันไม่เกิน 3 ตัว
- Lead เป็นคนรวมโค้ดเข้า main และรัน perf ทั้งระบบ

---

## 12. ความปลอดภัย (ห้ามลืมเมื่อเปิดให้ต่อจากอินเทอร์เน็ต)

- ทุกการเชื่อมต่อเข้ารหัส (QUIC/TLS) และ relay ต้องอ่านข้อมูลไม่ได้ (E2E)
- รหัสผ่าน/PIN สุ่มต่อ session และจำกัดจำนวนครั้งที่ใส่ผิด (กัน brute force)
- เครื่องที่จำไว้เข้าได้โดยไม่ใช้ PIN → ต้องลบออกจากรายการได้เสมอ และลายเซ็น device key ผิดนับเป็นความผิดเหมือน PIN
- host ต้องเห็นเสมอว่ามีคนกำลังคุมอยู่ และกดตัดการเชื่อมต่อได้ทันที

---

## 13. เรื่องที่ยังเปิดอยู่

- [ ] VPS สำหรับทดสอบข้ามอินเทอร์เน็ตจริง (Phase 3)
- [ ] เครื่อง Windows จริง (หรือ VM) สำหรับรัน `zremote.exe` และยืนยันตัวเลข perf
- [x] ทดสอบ Wayland บน GNOME จริง — ผู้ใช้ทดสอบ 2 เครื่อง Ubuntu GNOME บน Wi-Fi เดียวกันแล้ว ดูจอและคุมได้ (2026-12-09)
- [ ] ทดสอบ ID / จำเครื่อง / remote กลับ บน 2 เครื่องจริง (broadcast ผ่าน Wi-Fi จริง)
- [ ] Soak test 8 ชั่วโมง (ทำแล้วแค่ 10 นาที: client RAM คงที่, host เพิ่มใน 4 นาทีแรกแล้วนิ่ง)
- [ ] (ทางเลือก) ลดความละเอียดตามแบนด์วิดท์ สำหรับท่อที่แคบกว่าเนื้อหา (video บนท่อ 3 Mbit: G2G ~150 ms)

---

## 14. สิ่งที่ยังไม่ได้ทดสอบ

| ส่วน | สถานะ | ทดสอบแล้วแค่ไหน |
|---|---|---|
| Windows host/client | build ได้ `zremote.exe` ไฟล์เดียว | compile + clippy สำหรับ Windows เท่านั้น **ยังไม่เคยรัน** |
| Wayland portal (GNOME) | ใช้งานได้ | ผู้ใช้ทดสอบจริง 2 เครื่อง Ubuntu GNOME บน Wi-Fi (ดูจอ + คุม) · KDE ยังไม่ได้ลอง |
| ID / จำเครื่อง / remote กลับ | เขียนครบ | end-to-end บนเครื่องเดียว (หลาย config dir + discovery port) ผ่านทั้งหมด · broadcast บน Wi-Fi จริงและปุ่มในรายการบน UI (คลิกจริง) ยังไม่ได้ทดสอบ |
| ข้าม NAT จริง | เขียนครบ | hole punching + relay ทดสอบบน localhost (รวม PIN handshake) |
| UI บนจอจริงที่มี GPU | ทดสอบบน Xvfb (llvmpipe) | ภาพ, คลิก, คีย์ (รวม Ctrl+Shift+C) ผ่าน end-to-end |

---

## 15. สิ่งที่เปลี่ยนจากแผน

| แผนเดิม | ที่ทำจริง | เหตุผล |
|---|---|---|
| UI ด้วย eframe (egui) | winit + glutin + egui_glow | egui-winit กลืน Ctrl+C/X/V และไม่ส่ง modifier / CapsLock / Win → คุมเครื่องปลายทางไม่ครบ |
| Build `.exe` ด้วย cargo-xwin | mingw-w64 ใน `.tools/` (cargo-xwin ยังใช้ได้) | ติดตั้งได้โดยไม่ใช้ sudo; ได้ไฟล์เดียวเหมือนกัน |
| วัด RAM ด้วย RSS | private memory (USS) หักหน้าของ library GL driver | บน Xvfb ไม่มี GPU, Mesa llvmpipe โหลด libLLVM ~60 MB (RSS) / ~20 MB (private) ซึ่งเครื่องที่มี GPU ไม่โหลด แสดงตัวเลขเต็มไว้ในรายงานด้วย |
| Video ทนการสูญหาย | reliable stream เดียว + `FrameAck` จำกัดเฟรมบนสาย + adaptive bitrate | ง่ายกว่าและวัดแล้วผ่านเป้า Wi-Fi แย่ (freeze ≤ 200 ms) 5/5 รอบ |
| QUIC congestion control แบบ BBR | controller ของเราเองที่ไม่ลดเพราะ loss แบบสุ่ม | BBR/Cubic ของ quinn ลดความเร็วจน video ค้างบน Wi-Fi loss 2%; การคุมความแออัดย้ายไปที่ app (ดูความหน่วง) |
| tc netem / ip netns บนเครื่อง | netem ใน Docker | Ubuntu 26.04 ปิด user namespace แบบไม่ใช้ root |
