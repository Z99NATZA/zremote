# Rendezvous server

## สรุป

- ใช้เมื่อต้องการเชื่อมต่อด้วย **ID 9 หลัก** ผ่าน internet (อยู่หลัง NAT ทั้งคู่)
- รันบนเครื่องที่มี IP สาธารณะ: `zremote-server` เปิด **UDP 21116** (signaling, QUIC) และ **UDP 21117** (rendezvous + relay)
- พยายามต่อตรง (hole punching) ก่อน ≤ 2.5 s ไม่ได้ค่อยใช้ relay
- server **อ่านข้อมูล session ไม่ได้**: ภาพ/input เข้ารหัส TLS + PIN PAKE / device key ระหว่างปลายทางเท่านั้น
- ไม่มี server ก็ยังใช้ ID ได้ใน LAN (broadcast) — server จำเป็นเฉพาะการต่อข้าม internet ([devices.md](devices.md))

```bash
zremote-server [--signal 0.0.0.0:21116] [--relay 0.0.0.0:21117]
```

ฝั่งเครื่องที่ใช้ zremote ตั้งค่าที่อยู่ server อย่างใดอย่างหนึ่ง (เรียงตามลำดับความสำคัญ):

1. `--server host[:port]` (CLI)
2. `ZREMOTE_SERVER=host[:port]`
3. ไฟล์ `~/.config/zremote/server` (Windows: `%APPDATA%\zremote\server`)

relay port = signal port + 1

---

## รายละเอียด

### ลำดับการเชื่อมต่อ

```
client ── Connect{id, session} ──► server ── Incoming{session} ──► host
ทั้งคู่: UDP Punch{session, role} ──► server      (server เห็น public address)
         ◄── Peer{addr}                            (ได้ address ของอีกฝั่ง)
         Probe ──► peer                            (เปิด NAT ทั้งสองฝั่ง)
client QUIC ──────────────────────────► host       (ต่อตรง ≤ 2.5 s)
ไม่ได้: RelayBind{session} ──► server แล้ว client ต่อ QUIC มาที่ server
        server ส่งต่อ UDP ระหว่าง 2 address แบบไม่เปิดดู
```

- แต่ละทางใช้ UDP socket ใหม่: คุยกับ server บน socket นั้นก่อน (NAT mapping เดียวกับที่อีกฝั่งจะเห็น) แล้วค่อยส่งให้ quinn
- host bind relay ไว้ตั้งแต่แรก (ไม่ต้องรอ) client bind เมื่อต่อตรงไม่สำเร็จ
- หลังได้ connection ทุกทางเข้าสู่ handshake ปกติ (PIN หรือ device key) เหมือนต่อผ่าน LAN
- client ลอง LAN discovery และที่อยู่ล่าสุดก่อน (≤ 0.5 s เมื่อไม่เจอ) แล้วจึงมาที่ server

### ID

- เครื่องสุ่ม ID + secret 32 byte เองตอนเปิดครั้งแรก เก็บที่ `~/.config/zremote/identity` ([devices.md](devices.md#identity-ของเครื่อง))
- host ส่ง **server token** (`SHA-256("zremote/server-token" ‖ secret)`) ไม่ใช่ secret; server เก็บ hash ของ token → เครื่องอื่นแย่ง ID ไม่ได้ ถ้าชนจะได้ `IdTaken` แล้ว host สุ่มใหม่
- ID ที่ offline ยังถูกจองให้เจ้าของเดิม 24 ชั่วโมง

### Packet บน UDP

- rendezvous: `[00 'Z' 'R' '1'][postcard(Udp)]` — byte แรก `0x00` ไม่มีทางเป็น QUIC (QUIC ต้องมี bit 0x40)
- packet อื่นจาก address ที่ bind relay แล้ว → ส่งต่อให้คู่ของมัน

### ความปลอดภัยและการป้องกัน

- `Connect` ≤ 20 ครั้ง/นาที ต่อ IP (กันการไล่สุ่ม ID) → `SlowDown`
- `Status { ids }` (≤ 64 ID ต่อครั้ง) นับรายตัว ID: ≤ 128 ID/นาที ต่อ IP → ตอบ `Status { online }` ใช้แสดง ● / ○ ในรายการเครื่อง (ใช้ไล่หา ID ที่ online ได้ช้าพอๆ กับ `Connect`)
- `Punch` / `RelayBind` ใช้ได้เฉพาะ session ที่สร้างจาก `Connect` ที่สำเร็จ
- session หมดอายุ 60 s, relay ที่เงียบ 60 s ถูกลบ
- ID อย่างเดียวเข้าเครื่องไม่ได้: ยังต้องผ่าน PIN หรือเป็นเครื่องที่ host เชื่อใจ (มี rate limit ฝั่ง host)

### ทดสอบ

- `cargo test -p zremote-server` — server + host + client บน localhost ทั้งต่อตรงและผ่าน relay พร้อม PIN handshake จริง
- `ZREMOTE_FORCE_RELAY=1` บังคับ client ข้ามการต่อตรง (ใช้ทดสอบ relay)
- ข้าม NAT จริงยังไม่ได้ทดสอบ: ต้องใช้ VPS + 2 เครือข่ายจริง
