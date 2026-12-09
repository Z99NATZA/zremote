# Architecture

## สรุป

- binary เดียว `zremote` เป็นได้ทั้ง **host** (ถูกคุม) และ **client** (คุม) + binary แยก `zremote-server` (rendezvous)
- Cargo workspace แบบ flat: ทุก crate อยู่ใน `crates/zremote-*`
- `proto` อยู่ล่างสุด, `app` อยู่บนสุด, `host` กับ `client` ห้ามพึ่งกัน — ตรวจด้วย `cargo xtask check-deps`
- งานหนักอยู่บน OS thread ส่งต่อกันด้วย slot "เก็บแค่ล่าสุด" → latency ไม่สะสม

```
                 zremote-app            zremote-server
                 ↙         ↘                  ↓
        zremote-host     zremote-client      net
       ↙   ↓    ↓   ↘       ↙     ↓
 capture input codec  net ←┘    codec
     ↘   ↙               ↓
    zremote-portal      proto        (portal: Linux Wayland เท่านั้น)
```

---

## รายละเอียด

### Crate

| Crate | หน้าที่ |
|---|---|
| `zremote-proto` | message, `KeyCode`, `NormPos`, `RawFrame`, framing, clock, `slot::Latest`, signal (rendezvous) |
| `zremote-capture` | `Capturer`: DXGI (Windows), X11 (MIT-SHM + DAMAGE), Wayland (PipeWire โหลดตอน runtime) |
| `zremote-input` | `InputInjector`: SendInput, XTest, portal RemoteDesktop · `Held` กัน key ค้าง · keymap HID → evdev / scancode |
| `zremote-portal` | session xdg-desktop-portal เดียวที่ capture กับ input ใช้ร่วมกัน (เก็บ restore token) |
| `zremote-codec` | `VideoEncoder` / `VideoDecoder` (openh264) + แปลงสี SIMD (yuvutils-rs) |
| `zremote-net` | QUIC (quinn), TLS, PIN PAKE (SPAKE2), device key (Ed25519), LAN discovery, framing บน stream, rendezvous client |
| `zremote-host` | pipeline ฝั่ง host + รับ connection จาก LAN และจาก ID |
| `zremote-client` | pipeline ฝั่ง client (UI-agnostic, iOS reuse ได้), หาเครื่องจาก ID, presence |
| `zremote-app` | UI (winit + glutin + egui_glow), CLI headless, config, รายการเครื่องที่จำไว้ (`peers.rs` = `Trust` ของ host) |
| `zremote-server` | rendezvous: ID registry, hole punching, relay UDP |
| `xtask` | dev tasks (ไม่ถูก ship) |

### กฎ dependency (`cargo xtask check-deps`)

1. `host` ↛ `client` และ `client` ↛ `host`
2. `client` ↛ `capture`, `input` — client ต้อง portable
3. `proto` ↛ crate `zremote-*` ใดๆ และห้ามมี dependency เฉพาะ OS
4. มีแค่ `app` ที่ใช้ toolkit UI (`egui`, `glow`, `winit`, ...)

### Thread ฝั่ง host

```
[capture] ─Latest─► [encode] ─mpsc(2)─► [video task] ─QUIC uni─►
   ▲ recycle buffer      │ รอ: ช่องว่างใน mpsc + เฟรมค้างบนสาย < limit (FrameAck)
◄─QUIC uni─ [input task] ─std mpsc─► [inject: Held → injector]
◄─QUIC bi── [control]: Ping→Pong, RequestKeyframe, FrameAck
```

- **capture** จำกัดความถี่ที่ fps เป้าหมาย; จอนิ่ง = ไม่มีเฟรม
- **encode** หยิบเฉพาะเฟรมล่าสุด และหยิบเมื่อ network พร้อมเท่านั้น → ภาพสุดท้ายถูกส่งเสมอ ไม่มีคิวสะสม
- **flow control**: เฟรมที่ยังไม่ได้ `FrameAck` ต้องไม่เกิน `ceil(RTT / frame) + 2` (2–8) → เน็ตช้าลงทำให้ fps ลดแทนการหน่วง
- **inject** ผ่าน `Held` เสมอ; จบ session → ปล่อยทุกปุ่ม (modifier หลังสุด)

### Thread ฝั่ง client

```
─QUIC─► [video task] ─sync_channel(8)─► [decode: H.264 → RGBA] ─Latest─► UI
UI ─► send_input ─► [input task: รวม mouse move ติดกัน] ─QUIC─►
[control]: Ping ทุก 1 s (RTT + clock offset), FrameAck ทุกเฟรมที่รับ
```

### UI loop

- ใช้ winit + glutin + egui_glow เอง **ไม่ใช้ eframe** เพราะ egui-winit กลืน Ctrl+C/X/V และไม่ส่ง modifier / CapsLock / Win
- ระหว่าง session: keyboard event ดิบไปเครื่องปลายทางก่อน egui; mouse ไปปลายทางเมื่ออยู่บนภาพและไม่ได้อยู่บน toolbar
- ภาพปลายทาง upload ตรงเข้า GL texture (`tex_sub_image_2d`) ไม่ผ่าน egui
- ไม่มี vsync wait; วาดใหม่เฉพาะเมื่อมีเฟรม/เหตุการณ์ (idle CPU ~0)

### โค้ดเฉพาะ OS

- `#[cfg(windows)]` / `#[cfg(target_os = "linux")]` + `[target.'cfg(...)'.dependencies]`
- Linux เลือก backend ตอน runtime: `XDG_SESSION_TYPE` → `WAYLAND_DISPLAY` → `DISPLAY`
- libpipewire โหลดด้วย dlopen: build ไม่ต้องมี header, binary เปิดได้บนเครื่องที่ไม่มี PipeWire

### Build profiles

| Profile | ใช้เมื่อ | ตั้งค่า |
|---|---|---|
| `dev` | พัฒนา | dependency `opt-level = 2` |
| `release` | perf test | default + line tables |
| `dist` | ship | `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip` |

Windows: `+crt-static` และ link libstdc++/winpthread แบบ static → `.exe` ไฟล์เดียว ใช้แค่ DLL ของระบบ

### Error handling และ logging

- library: `thiserror` · `app` / `xtask` / `server`: `anyhow`
- log: `tracing` (ระดับตั้งด้วย `ZREMOTE_LOG=debug|info|warn`)
