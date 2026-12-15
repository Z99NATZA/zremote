# Protocol

## สรุป

- 1 session = 1 QUIC connection (ALPN `zremote/3`) แยก 3 channel: **Control**, **Input**, **Video**
- ทุก message: `[len: u32 LE][body]`, body เป็น [postcard](https://docs.rs/postcard)
- Key ส่งเป็น **ตำแหน่งปุ่ม** (USB HID usage) — layout ภาษาเป็นของ host
- Mouse ส่งเป็น **สัดส่วนของจอ** (`u16` 0–65535) — จอสองฝั่งขนาดต่างกันได้
- เวลาเป็น µs ของ monotonic clock ฝั่ง host
- client เลือก fps เองด้วย `SetFps` (host ใช้ค่าของตัวเองถ้า client ไม่ส่ง)
- client ส่ง `FrameAck` ทุกเฟรม → host ไม่ปล่อยเฟรมค้างบนสายเกินที่ RTT ต้องใช้ (latency ไม่สะสม)
- เชื่อมต่อด้วย ID ผ่าน rendezvous server: ดู [server.md](server.md)

---

## รายละเอียด

### Version

- `PROTOCOL_VERSION = 3` (`zremote-proto`) — 2 เพิ่ม `InputStatus`, 3 เพิ่ม `SetFps`
- เปลี่ยน wire format แบบไม่ compatible → bump version และ ALPN (`zremote/N`) — peer ต่าง version จะ fail ตั้งแต่ handshake (TLS alert `no_application_protocol` → client แสดง "เวอร์ชันไม่ตรงกัน…")
- link ไป rendezvous server ใช้ ALPN แยก `SIGNAL_ALPN = zremote/2` ที่ไม่เปลี่ยนตาม version นี้ (message ของ server มี version ของตัวเอง) → bump protocol แล้วไม่ต้อง deploy server ใหม่
- default port: `21118`

### Channel

| Channel | ลักษณะ | เนื้อหา |
|---|---|---|
| Control | reliable, ordered | `Hello`, `AuthStep`, `AuthResult`, `SessionStart`, `SetFps`, `RequestKeyframe`, `FrameAck`, `Ping`/`Pong`, `Bye`, `InputStatus` |
| Input | reliable, ordered, priority สูงสุด | `InputEvent` |
| Video | reliable stream เดียว | `VideoHeader` + H.264 — decode พังเมื่อไหร่ client ส่ง `RequestKeyframe` |

### Framing

```
control / input:  [len: u32 LE][postcard(msg)]
video:            [len: u32 LE][header_len: u16 LE][postcard(VideoHeader)][H.264 Annex B]
```

- payload ของ video copy ตรงๆ ไม่ผ่าน serde
- ขนาดสูงสุด: control/input 64 KB, video 16 MB — เกินถือว่าผิดปกติ ปิด connection

### ลำดับ session

```
client                         host
  │── Hello ──────────────────→ │
  │ ←────────────────── Hello ──│
  │ ←──── AuthStep (PAKE) ────→ │   หลายรอบ
  │ ←─────────────── AuthResult │
  │ ←───────────── SessionStart │
  │ ←═══════════════ Video ═════│
  │ ════ Input ═══════════════→ │
  │── Ping ───────────────────→ │   ทุก 1 s
  │ ←─────────────────── Pong ──│
```

### Authentication

```
client                                   host
  Hello ───────────────────────────────►
  ◄─────────────────────────────── Hello
  AuthStep(spake_c) ───────────────────►
  ◄──────────────────── AuthStep(spake_h)
  AuthStep(mac_c) ─────────────────────►   host ตรวจ: client รู้ PIN
  ◄───────────────────── AuthStep(mac_h)   client ตรวจ: host รู้ PIN
  ◄─────────────────────── AuthResult(Ok)
```

- SPAKE2 (Ed25519) จาก PIN → `key` ร่วมกัน; PIN ไม่เคยถูกส่งบน network และเดาแบบ offline ไม่ได้
- `mac = HMAC-SHA256(key, role ‖ TLS exporter)` → ผูกกับ TLS session นี้ (channel binding): MITM มี TLS 2 ชุด exporter ไม่ตรง → fail ทั้งสองฝั่ง
- cert ของ host เป็น self-signed สร้างใหม่ทุกครั้ง; client ยอมรับทุก cert แต่ยังตรวจ handshake signature
- กัน brute force (`AuthLimiter`): ต่อ IP ผิดฟรี 3 ครั้ง แล้ว lock 10 s → 20 s → … ≤ 10 นาที; ทั้งเครื่องผิดเกิน 20 ครั้ง/นาที → lock ทุกคน 1 นาที
- host ส่ง `AuthResult(Err)` แล้วรอจนถึงปลายทางก่อนปิด connection

### Frame rate (`SetFps`)

- client ส่ง `SetFps(n)` ทันทีหลัง auth (ค่าจากหน้าหลัก หรือ `connect --fps N`)
- host clamp เป็น `1..=MAX_FPS` (60) แล้วใช้ทั้ง capture, flow control และ bitrate เริ่มต้นของ encoder (bitrate ∝ fps)
- encoder เปิดไปแล้วที่ fps อื่น → สร้างใหม่ (ได้ keyframe 1 เฟรม) — เกิดได้ตอนเริ่มเมื่อ `SetFps` มาถึงหลังเฟรมแรก
- ส่งซ้ำระหว่าง session ได้ (UI ยังไม่มีปุ่มนี้)

### Flow control (`FrameAck`)

- client ส่ง `FrameAck { seq }` เมื่อได้รับเฟรม `seq`
- host encode เฟรมใหม่ได้เมื่อ `sent − acked < limit`, `limit = clamp(ceil(RTT / frame_interval) + 2, 2, 8)`
- `RTT` ในสูตรคือ RTT **ต่ำสุด**ของ session (ถ้าใช้ RTT ปัจจุบัน คิวที่ยาวขึ้นจะยิ่งยอมให้เฟรมค้างมากขึ้น)
- client ack **หลัง decode** → decoder ช้าก็ทำให้ host ช้าลงด้วย ไม่มีคิวสะสมฝั่ง client; ถ้าคิว decode เต็มจะทิ้งเฟรมแล้วขอ keyframe
- ผล: เน็ตแคบลง → fps ลดเอง แต่ latency ไม่สะสมใน buffer ของ QUIC

### Adaptive bitrate (host)

- ทุก 500 ms: ถูก gate กั้น > 25% ของเวลา หรือ RTT > 2 × RTT ต่ำสุด + 20 ms → bitrate × 0.7; กั้น < 5% และ RTT ใกล้ต่ำสุด → × 1.15 (สูงสุด = ค่าเริ่มต้น, ต่ำสุด 300 kbps)
- เปลี่ยนด้วย `ENCODER_OPTION_BITRATE` ระหว่างทำงาน → ไม่เกิด keyframe; encoder ไม่ข้ามเฟรม (ลดคุณภาพแทน)

### Congestion control ของ QUIC

- ใช้ controller ของเราเอง (`zremote-net/src/cc.rs`) แทน BBR/Cubic: loss แบบสุ่มไม่ทำให้ลดความเร็ว (ลดเมื่อ loss > 10% ใน 1 วินาที หรือ persistent congestion), window = 2 × ข้อมูลที่ส่งถึงต่อ RTT ใน [256 KB, 8 MB]
- การคุมความแออัดจริงทำที่ app ด้วยความหน่วง (flow control + adaptive bitrate ด้านบน)

### InputEvent

| Event | ข้อมูล |
|---|---|
| `MouseMove(NormPos)` | ตำแหน่งแบบสัดส่วน |
| `MouseButton { button, pressed }` | Left / Right / Middle / Back / Forward |
| `Wheel { dx, dy }` | หน่วย 1/120 notch (`WHEEL_DELTA`), `dy > 0` = เลื่อนขึ้น, `dx > 0` = ขวา |
| `Key { code, pressed }` | `KeyCode` = HID usage |
| `ReleaseAll` | client เสีย focus → host ปล่อยทุกปุ่มที่ค้าง |

host กรองทุก event ผ่าน `Held` (`zremote-input`):
- release ของปุ่มที่ไม่ได้กด → ทิ้ง
- `ReleaseAll` / disconnect → ปล่อยทุกปุ่ม โดยปล่อย modifier **ทีหลังสุด**
- ผู้ใช้ฝั่ง host ปิด keyboard / mouse (`Allow`) → event ชนิดนั้นถูกทิ้ง และปุ่มชนิดนั้นที่ค้างอยู่ถูกปล่อยทันที (`Held::restrict`, เช็คทุก ≤ 100 ms แม้ไม่มี event เข้ามา)

### InputStatus (host → client)

host บอก client ว่า input ไปถึง desktop ไหม — ส่งครั้งแรกหลัง `SessionStart` และทุกครั้งที่เปลี่ยน

| field | ความหมาย |
|---|---|
| `desktop: Starting` | กำลังเตรียม |
| `desktop: Ready` | inject ได้ |
| `desktop: NotGranted` | desktop ปฏิเสธ input ที่ส่งจริง (Wayland: แชร์แบบดูอย่างเดียว) — host ลืมสิทธิ์ที่จำไว้ session ถัดไป GNOME จะถามใหม่ |
| `desktop: Failed` | เปิดหรือส่ง input ไม่ได้ด้วยเหตุอื่น |
| `keyboard`, `mouse` | สวิตช์ของเจ้าของเครื่อง (`Allow`) |

- host ส่ง control ทั้งหมด (Pong, InputStatus) จาก task เดียว อ่านกับเขียนแยก task กัน
- `Ready` / `NotGranted` ตัดสินจากผลของ event ล่าสุดที่ inject จริง — ไม่ใช้ค่า `devices` ที่ portal ตอบ (GNOME 50 ตอบมาไม่มี keyboard / pointer ทั้งที่คุมได้)

### NormPos

```
x = round(px / (width - 1) * 65535)      client: pixel → norm
px = round(x * (width - 1) / 65535)      host:   norm → pixel
```

ทุก pixel ที่ความกว้างถึง 3840 round-trip ได้ตรง (มี test)

### KeyCode

`KeyCode(u16)` = USB HID Keyboard/Keypad page (0x07) เช่น `A = 0x04`, `ENTER = 0x28`, `CONTROL_LEFT = 0xE0`

- เป็น newtype ไม่ใช่ enum → code ที่ไม่รู้จักยังส่งผ่านได้ host รุ่นเก่าแค่ ignore
- host map เป็น scancode ของตัวเอง (Windows scan code / evdev) แล้ว OS ใช้ layout ของ host แปลงเป็นตัวอักษร
- `Win` = `META_LEFT` = Super บน Linux
- `Ctrl+Alt+Del` ส่งไป Windows ไม่ได้ (ต้องใช้ Service — นอก scope)

### Clock

- `VideoHeader.capture_us` / `encoded_us` = host monotonic µs
- client ประมาณ offset จาก `Ping { client_us }` / `Pong { client_us, host_us }`:
  `offset ≈ host_us - (client_send + client_recv) / 2`
- ใช้คำนวณ latency (capture → decoded) ใน stats overlay และ perf report

### Session จบ

- client ส่ง `Bye` ทันทีที่กดตัดการเชื่อมต่อ (ไม่รอ tick) แล้วปิด QUIC
- host ปิด connection อื่นที่เข้ามาระหว่างมี session ด้วย code 2 = busy (client แสดง "ปลายทางกำลังถูกใช้งานอยู่")
