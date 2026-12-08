# เอกสาร zremote

| ไฟล์ | เรื่อง |
|---|---|
| [scope.md](scope.md) | scope, เป้า perf/footprint, phase — **อ่านก่อน** |
| [architecture.md](architecture.md) | crate, กฎ dependency, pipeline |
| [protocol.md](protocol.md) | wire format, message, keycode, coordinate |
| [ui.md](ui.md) | หลักการออกแบบ UI และสี |
| [dev/setup.md](dev/setup.md) | ติดตั้งเครื่องมือ dev และ environment ทดสอบ |
| [dev/xtask.md](dev/xtask.md) | คำสั่ง `cargo xtask` |
| [perf/LOG.md](perf/LOG.md) | บันทึกผลวัด perf/footprint ทุกรอบ |
| [commit-guide.md](commit-guide.md) | รูปแบบ commit message |

## สถานะ

| Phase | งาน | สถานะ |
|---|---|---|
| 0 | workspace, proto, trait, xtask | ✅ |
| 1 | X11 + Windows host, LAN | ⏳ |
| 2 | Wayland host | — |
| 3 | ID server, NAT, relay | — |
