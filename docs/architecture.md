# Architecture

## สรุป

- binary เดียว `zremote` เป็นได้ทั้ง **host** (ถูกคุม) และ **client** (คุม)
- Cargo workspace แบบ flat: ทุก crate อยู่ใน `crates/zremote-*`
- `proto` อยู่ล่างสุด, `app` อยู่บนสุด, `host` กับ `client` ห้ามพึ่งกัน
- โค้ดเฉพาะ OS ซ่อนหลัง trait — ตรวจกฎอัตโนมัติด้วย `cargo xtask check-deps`

```
              zremote-app
              ↙         ↘
     zremote-host     zremote-client
      ↓    ↓    ↘       ↙     ↓
 capture  input   net      codec
                   ↓
                 proto
```

---

## รายละเอียด

### Crate

| Crate | หน้าที่ | Trait หลัก |
|---|---|---|
| `zremote-proto` | message, `KeyCode`, `NormPos`, `RawFrame`, framing | — |
| `zremote-capture` | จับภาพจอ: DXGI / X11 / Wayland | `Capturer` |
| `zremote-input` | inject input: SendInput / XTest / portal + `Held` (กัน key ค้าง) | `InputInjector` |
| `zremote-codec` | H.264 encode/decode | `VideoEncoder`, `VideoDecoder` |
| `zremote-net` | QUIC, auth, channel | — |
| `zremote-host` | pipeline ฝั่ง host | — |
| `zremote-client` | pipeline ฝั่ง client (UI-agnostic, iOS reuse ได้) | — |
| `zremote-app` | UI egui + glow → binary `zremote` | — |
| `xtask` | dev tasks (ไม่ถูก ship) | — |

### กฎ dependency (`cargo xtask check-deps` ตรวจให้)

1. `host` ↛ `client` และ `client` ↛ `host`
2. `client` ↛ `capture`, `input` — client ต้อง portable
3. `proto` ↛ crate `zremote-*` ใดๆ และห้ามมี dependency เฉพาะ OS
4. มีแค่ `app` ที่ใช้ `eframe` / `egui` / `glow` / `winit`

### โค้ดเฉพาะ OS

```rust
#[cfg(windows)]             mod dxgi;
#[cfg(target_os = "linux")] mod x11;
#[cfg(target_os = "linux")] mod wayland;
```

dependency เฉพาะ OS ใส่ใน `[target.'cfg(windows)'.dependencies]` — build บน Linux จะไม่ดึง crate ของ Windows

Linux เลือก backend ตอน runtime (`capture::detect()`):
`XDG_SESSION_TYPE` → `WAYLAND_DISPLAY` → `DISPLAY` (Wayland ชนะ เพราะ `DISPLAY` บน Wayland คือ XWayland ซึ่งมองไม่เห็นหน้าต่าง Wayland)

### Pipeline และ threading

```
host:   [capture] → [color convert + encode] → [send]          ← thread ละขั้น
        [recv input] → Held.filter → [inject]                    ← แยก thread, priority สูง

client: [recv] → [decode] → [render (UI thread)]
        [UI events] → [send input]
```

- งานหนัก (capture / encode / decode) อยู่บน OS thread ปกติ — **ไม่อยู่ใน async**
- tokio ใช้แค่ฝั่ง network
- ระหว่างขั้นส่งต่อด้วย **slot เก็บแค่ item ล่าสุด** (ไม่ใช่ queue) → latency ไม่สะสม
- `Capturer::recycle()` คืน buffer ให้ใช้ซ้ำ (pool สูงสุด 3 เฟรม)
- `Capturer::next_frame()` คืน `None` เมื่อจอไม่เปลี่ยน → จอนิ่งไม่ส่งอะไร

### Error handling และ logging

- library crate: `thiserror`, `app` / `xtask`: `anyhow`
- log: `tracing`

### Build profiles

| Profile | ใช้เมื่อ | ตั้งค่า |
|---|---|---|
| `dev` | พัฒนา | dependency `opt-level = 2`, โค้ดเรา debug |
| `release` | ทดสอบ perf | default + line tables |
| `dist` | ship | `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip` |

Windows target ใช้ `+crt-static` → `.exe` ไฟล์เดียว ไม่ต้องลง VC++ Runtime
