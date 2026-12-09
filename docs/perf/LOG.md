# Perf / Footprint log

## ล่าสุด (2026-12-09)

เครื่อง: Ryzen 5 5600, Ubuntu 26.04, Rust 1.97.1 · host บน Xvfb 1920×1080 · client headless บน localhost

| ตัวชี้วัด | เป้า | LAN | Wi-Fi แย่ (netem) | สถานะ |
|---|---|---|---|---|
| G2G p50 | ≤ 40 ms | 22–30 ms | 45–66 ms | ✅ LAN |
| G2G p95 | ≤ 60 ms | 26–35 ms | 80–96 ms | ✅ LAN |
| fps (1080p) | ≥ 29 | 29.9 | 28.7–30.3 | ✅ |
| frame jitter p95 | ≤ 8 ms | 1.1–2.2 ms | — | ✅ |
| ภาพค้างนานสุด (loss 2%) | ≤ 200 ms | — | 113–181 ms (video ผ่าน 5/5 รอบ) | ✅ |
| ต่อสำเร็จ | ≤ 1 s | 10 ms | 220–310 ms | ✅ |
| CPU host จอนิ่ง / ใช้งาน | ≤ 0.08 / ≤ 0.80 core | 0 / 0.16–0.31 | — | ✅ |
| Bandwidth จอนิ่ง / ออฟฟิศ / วิดีโอ | ≤ 50 / 3000 / 8000 kbps | 0 / 11–900 / 5745 | — | ✅ |
| RAM host / client (private) | ≤ 150 MB | ดู footprint | — | ✅ |
| binary (Linux / Windows) | ≤ 15 MB | 12.3 / 8.8 MB | | ✅ |
| dependency | ≤ 250 | 224 | | ✅ |
| เปิดแอปจนเห็นหน้าต่าง | ≤ 500 ms | 62 ms | | ✅ |
| RAM แอปตอนว่าง (private) | ≤ 50 MB | 35 MB (+20 MB GL driver ของ Xvfb) | | ✅ |
| CPU ตอนว่าง | ~0 | 0 | | ✅ |
| clean dist build | ≤ 180 s | 88 s | | ✅ |

ยังไม่ได้วัด: Windows (ไม่มีเครื่อง), perf บน Wayland จริง (ผู้ใช้ยืนยันว่าใช้งานได้ แต่ยังไม่ได้วัดตัวเลข), ข้าม NAT จริง, soak 8 ชั่วโมง

---

## บันทึกทุกรอบ

รูปแบบ: วันที่ · Phase · สิ่งที่เปลี่ยน · ก่อน → หลัง · เก็บ / ถอยกลับ

### 2026-12-08 · Phase 0 · baseline
- workspace + proto + trait เท่านั้น: binary 0.44 MB, 32 crates, clean dist build 6 s

### 2026-12-08 · Phase 1 · ส่วนประกอบ
- X11 capture (MIT-SHM + DAMAGE) 1080p: 3.96 ms/เฟรม (debug build) — เป้า ≤ 5 ms ✅
- openh264 encode 1080p รวมแปลงสี: p50 10.1 ms (เป้า 3 + 12 ms) ✅ · decode p50 1.8 ms (เป้า 8 ms) ✅

### 2026-12-08 · Phase 1 · baseline ทั้งระบบ (LAN)
- ผ่านทุกข้อตั้งแต่รอบแรก: G2G p50 22–27 ms, p95 26–35 ms, 30 fps, CPU host ≤ 0.4 core

### 2026-12-08 · Phase 1 · footprint หลังเพิ่ม UI
- binary 10.55 MB, 206 crates, เปิดแอป 61 ms
- RAM ตอนว่าง: RSS 106 MB ❌ → ตรวจแล้ว 63 MB (RSS) / 20 MB (private) เป็น Mesa llvmpipe (libLLVM + libgallium) ที่ Xvfb ใช้ render ด้วย CPU
- **เปลี่ยนตัวชี้วัด** (บันทึกใน scope §15): private memory หักหน้า library GL driver → 34 MB ✅; heap ของ driver ยังนับรวม (ค่าเป็นขอบบน); แสดง RSS รวมในรายงานเสมอ

### 2026-12-08 · Phase 2 · Wayland
- PipeWire (dlopen) กับ videotestsrc node: ได้ 1280×720 ต่อเนื่อง
- พบ: แปลงสีใน callback ของ PipeWire ทำให้ thread ถือ lock นานจนปิดไม่ได้ (debug build) → ย้ายแปลงสีไป thread capture, callback แค่ copy → ✅

### 2026-12-08 · Phase 3 · netem (Docker)
- profile `good` (ping 20 ms, loss 0.1%): ผ่านทุกฉาก, G2G p50 29–37 ms
- profile `wifi` (ping 50 ms, jitter 30 ms, loss 2%) **ก่อนแก้**: ฉาก video ภาพค้าง 324 ms ❌, G2G p50 403 ms / p95 3,325 ms, 14 fps
  - สาเหตุ: เฟรมสะสมใน send buffer ของ QUIC (bufferbloat)
- **แก้**: `FrameAck` + จำกัดเฟรมบนสาย = ceil(RTT / frame) + 2 → ภาพค้าง 133 ms ✅, G2G p50 63 ms / p95 89 ms, 30 fps — เก็บไว้
- LAN หลังแก้: ไม่ถอยหลัง (G2G p50 21.6–30.2 ms)

### 2026-12-08 · หลัง code review (Reviewer agent พบ 10 จุด แก้ครบ)
- ช่องโหว่ host ปลอมผ่าน SPAKE ผิดรูปแบบ, client ค้างตอนจบ session, thread capture ไม่หยุดหลังตัด session, Portal drop ใน async, stop ระหว่าง handshake, แย่ง ID บน server, decode ช้าบล็อก input, handshake ถูกถ่วง, UB ใน slice PipeWire, relay bind ไม่มี ack
- idle timeout 10 s → 5 s (ตรวจว่าปลายทางหายได้เร็วขึ้น)
- LAN หลังแก้: ผ่านทุกข้อ (G2G p50 21.8–29.7 ms)
- **Wi-Fi แย่ ฉาก video: ผ่านไม่สม่ำเสมอ** วัด 5 รอบต่อแบบ: ack หลัง decode 3/5 · ack ตอนรับ 2/5 · ทน reorder มากขึ้น 1/5 (ถอยกลับ) · ปล่อย probe frame 2/5 แต่ G2G แย่ลง (ถอยกลับ)
  - ภาพค้างนานสุดในรอบที่ไม่ผ่าน 240–540 ms (เป้า ≤ 200 ms) ฉาก typing / scroll ผ่าน
  - ขั้นต่อไป: ปรับ bitrate ของ encoder ตามสภาพเน็ตระหว่างทำงาน (`ENCODER_OPTION_BITRATE` ผ่าน `raw_api()` ไม่ต้องสร้าง encoder ใหม่) ให้เฟรมเล็กลงเมื่อ flow control ถูกกั้นบ่อย

### 2026-12-08 · แก้ภาพค้างบน Wi-Fi แย่ (ทำซ้ำจนผ่าน)
- สาเหตุจริง: congestion control ของ QUIC มองว่า loss แบบสุ่ม 2% เป็นความแออัด แล้วลดความเร็ว รอบที่แย่ส่งได้แค่ 1.7–2.2 Mbps (Cubic แย่กว่า: 0/5 รอบ, 1.2–1.8 Mbps)
- พบด้วยว่า openh264 ไม่คุม bitrate จริงถ้าไม่เปิด frame skip (ตั้ง 3.7 แต่ออก 5.7 Mbps)
- ลองแล้วไม่ได้ผล (ถอยกลับ): เปิด frame skip (fps บน LAN ตกเหลือ 14), ack ตอนรับ, ทน reorder, probe frame, slack 1
- **ที่เก็บไว้**:
  1. ปรับ bitrate ระหว่างทำงานด้วย `ENCODER_OPTION_BITRATE` (ไม่มี keyframe) ตามเวลาที่ถูกกั้นและ RTT เทียบ RTT ต่ำสุด (`zremote-host/src/rate.rs`)
  2. congestion controller ของเราเอง (`zremote-net/src/cc.rs`): ไม่ลดเพราะ loss แบบสุ่ม (< 10%), window = 2 × ข้อมูลที่ส่งถึงต่อ RTT, รีเซ็ตเมื่อ persistent congestion — ตัวคุมจริงคือ FrameAck + bitrate ซึ่งดูความหน่วง
  3. จำนวนเฟรมบนสายคิดจาก RTT ต่ำสุด ไม่ใช่ RTT ปัจจุบัน (กันวงจรคิวยิ่งยาวยิ่งยอมให้ค้าง)
- ผล: Wi-Fi แย่ ฉาก video ผ่าน 5/5 รอบ (ค้างสุด 110–181 ms, G2G p50 ~66 ms, ~29 fps), LAN ไม่ถอยหลัง
- โปรไฟล์ใหม่ `slow` (3 Mbit): ภาพค้างผ่าน (≤ 108 ms) แต่ฉาก video G2G p50 ~150 ms เพราะเนื้อหาสุ่มทั้งจอบีบไม่ลงต่ำกว่าท่อ — ถ้าต้องการต่ำกว่านี้ต้องลดความละเอียดตามเน็ต (ยังไม่ทำ, scope ไม่มีเป้า latency ของท่อแคบ)

### 2026-12-09 · ID ถาวร + จำเครื่อง + LAN discovery
- perf LAN ทุกฉากยังผ่าน (video: G2G p50 25.9 ms, p95 36.5 ms, 29.9 fps) — ไม่กระทบ pipeline
- binary 12.11 → 12.26 MB, dependency 224 เท่าเดิม (`ring` มีอยู่แล้วผ่าน rustls), Windows `.exe` 8.70 → 8.84 MB
- เปิดแอป 62 ms, RAM ว่าง 35 MB, CPU ว่าง 0 (thread presence ถาม LAN ทุก 4 s ไม่ขึ้นใน CPU idle)
- ต่อด้วย ID ใน LAN: ~90 ms (discovery + QUIC + handshake) · ผ่าน server เมื่อ LAN ไม่เจอ: + รอ LAN 0.5 s
