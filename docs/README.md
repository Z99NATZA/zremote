# เอกสาร zremote

| ไฟล์ | เรื่อง |
|---|---|
| [scope.md](scope.md) | scope, เป้า perf/footprint, phase — **อ่านก่อน** |
| [architecture.md](architecture.md) | crate, กฎ dependency, pipeline, thread |
| [protocol.md](protocol.md) | wire format, message, keycode, flow control |
| [devices.md](devices.md) | ID, เครื่องที่จำไว้, remote กลับ, LAN discovery |
| [server.md](server.md) | rendezvous server: hole punching, relay |
| [ui.md](ui.md) | หลักการออกแบบ UI และสี |
| [dev/setup.md](dev/setup.md) | เครื่องมือ dev และ environment ทดสอบ |
| [dev/xtask.md](dev/xtask.md) | คำสั่ง `cargo xtask` |
| [perf/LOG.md](perf/LOG.md) | ผลวัด perf/footprint ทุกรอบ |
| [commit-guide.md](commit-guide.md) | รูปแบบ commit message |

## สถานะ

| Phase | งาน | สถานะ |
|---|---|---|
| 0 | workspace, proto, trait, xtask | ✅ |
| 1 | X11 + Windows host, LAN, UI | ✅ Linux ทดสอบครบ · Windows build ได้แต่**ยังไม่เคยรันบน Windows จริง** |
| 2 | Wayland host (portal + PipeWire) | ✅ PipeWire ทดสอบแล้ว · portal บน GNOME **รอทดสอบกับเครื่องจริง** (ต้องกดอนุญาต) |
| 3 | ID server, hole punching, relay | ✅ ทดสอบบน localhost · ข้าม NAT จริงรอ VPS |
| — | ID ถาวร, LAN discovery, จำเครื่อง, remote กลับ | ✅ ทดสอบ end-to-end บนเครื่องเดียว (หลาย config) · 2 เครื่องจริงรอทดสอบ |

รายละเอียดสิ่งที่ยังไม่ได้ทดสอบ: [scope.md §14](scope.md#14-สิ่งที่ยังไม่ได้ทดสอบ)
