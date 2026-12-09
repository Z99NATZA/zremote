# Protocol

## สรุป

- 1 session = 1 QUIC connection (ALPN `zremote/2`) แยก 3 channel: **Control**, **Input**, **Video**
- ทุก message: `[len: u32 LE][body]`, body เป็น [postcard](https://docs.rs/postcard)
- Key ส่งเป็น **ตำแหน่งปุ่ม** (USB HID usage) — layout ภาษาเป็นของ host
- Mouse ส่งเป็น **สัดส่วนของจอ** (`u16` 0–65535) — จอสองฝั่งขนาดต่างกันได้
- เวลาเป็น µs ของ monotonic clock ฝั่ง host
- client ส่ง `FrameAck` ทุกเฟรม → host ไม่ปล่อยเฟรมค้างบนสายเกินที่ RTT ต้องใช้ (latency ไม่สะสม)
- ยืนยันตัวตนด้วย PIN (ครั้งแรก) หรือ device key (เครื่องที่จำไว้) — ดู [devices.md](devices.md)
- หาเครื่องจาก ID: LAN broadcast (UDP 21119) แล้วค่อย rendezvous server — ดู [devices.md](devices.md), [server.md](server.md)

---

## รายละเอียด

### Version

- `PROTOCOL_VERSION = 2` (`zremote-proto`) — v2 เพิ่ม device ID/key ใน `Hello` และโหมด Key
- เปลี่ยน wire format แบบไม่ compatible → bump version และ ALPN (`zremote/N`) — peer ต่าง version จะ fail ตั้งแต่ handshake
- default port: `21118` (QUIC), `21119` (LAN discovery, UDP)

### Channel

| Channel | ลักษณะ | เนื้อหา |
|---|---|---|
| Control | reliable, ordered | `Hello`, `AuthStep`, `AuthResult`, `SessionStart`, `RequestKeyframe`, `FrameAck`, `Ping`/`Pong`, `Bye` |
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
  Hello{name, device, mode} ───────────►
  ◄────────────────────── Hello{name, device}
mode = Pin (ครั้งแรก):
  AuthStep(spake_c) ───────────────────►
  ◄──────────────────── AuthStep(spake_h)
  AuthStep(mac_c) ─────────────────────►   host ตรวจ: client รู้ PIN
  ◄───────────────────── AuthStep(mac_h)   client ตรวจ: host รู้ PIN
mode = Key (เครื่องที่จำไว้):
                                           host ตรวจ: เชื่อใจ device นี้ไหม ไม่ → AuthResult(NotTrusted)
ทั้งสองโหมด:
  ◄───────────────────── AuthStep(sig_h)   client ตรวจ: host มี private key ของ device key
  AuthStep(sig_c) ─────────────────────►   host ตรวจ: client มี private key
  ◄─────────────────────── AuthResult(Ok)
```

- `device = DeviceInfo { id, key (Ed25519 public), port }` — `port` = port ที่ host ฝั่งนั้นฟังอยู่ (ไว้ต่อกลับ)
- client หยุดทันทีถ้า `Hello` ของ host มี ID/key ไม่ตรงกับที่ตั้งใจต่อ (`WrongDevice`) ก่อนพิสูจน์อะไร
- client รออีกฝั่งก่อนส่ง step ถัดไปเสมอ → ถ้า host ปฏิเสธ client จะอ่านเจอ `AuthResult(Err)` แทน connection หลุด
- `sig = Ed25519(label ‖ role ‖ TLS exporter)` ผูกกับ TLS session เหมือน MAC
- SPAKE2 (Ed25519) จาก PIN → `key` ร่วมกัน; PIN ไม่เคยถูกส่งบน network และเดาแบบ offline ไม่ได้
- `mac = HMAC-SHA256(key, role ‖ TLS exporter)` → ผูกกับ TLS session นี้ (channel binding): MITM มี TLS 2 ชุด exporter ไม่ตรง → fail ทั้งสองฝั่ง
- cert ของ host เป็น self-signed สร้างใหม่ทุกครั้ง; client ยอมรับทุก cert แต่ยังตรวจ handshake signature (ตัวตนจริงพิสูจน์ด้วย PIN / device key ด้านบน)
- ลายเซ็น device key ผิด นับเป็นความผิดใน `AuthLimiter` เหมือน PIN ผิด
- กัน brute force (`AuthLimiter`): ต่อ IP ผิดฟรี 3 ครั้ง แล้ว lock 10 s → 20 s → … ≤ 10 นาที; ทั้งเครื่องผิดเกิน 20 ครั้ง/นาที → lock ทุกคน 1 นาที
- host ส่ง `AuthResult(Err)` แล้วรอจนถึงปลายทางก่อนปิด connection

### LAN discovery (UDP 21119)

```
[00 'Z' 'D' '1'][postcard(Discovery)]
Query { ids: Vec<u64> }   client → broadcast   (≤ 64 ID)
Here  { id, port }        host → ผู้ถาม         (ตอบเฉพาะเมื่อ ID ของตัวเองอยู่ใน ids)
```

รายละเอียดการใช้งาน: [devices.md](devices.md#ลำดับการหาเครื่องจาก-id-client)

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
