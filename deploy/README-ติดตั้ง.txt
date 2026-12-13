SAM Server (Rust + SQLite) — ติดตั้งบน Windows Server
=====================================================
1) แตก zip ไปที่โฟลเดอร์ถาวร เช่น C:\SAM
2) (ถ้ามีข้อมูลเดิมจากระบบ Go) คัดลอก data.sqlite และโฟลเดอร์ uploads\ มาวางในโฟลเดอร์เดียวกับ sam-server.exe
   — ไฟล์เดิมใช้ได้เลย ระบบจะ migrate ให้อัตโนมัติ (ปิดระบบเก่าก่อนคัดลอก)
3) (ไม่ต้องแก้อะไรก็ติดตั้งได้ — ค่าเริ่มต้นคือพอร์ต 8092) ถ้าต้องการแก้ server.env เช่น UPDATE_TOKEN สำหรับ repo private ให้แก้ก่อนกดติดตั้ง
4) ดับเบิลคลิก install.bat  (ขอสิทธิ์ Administrator)
   -> ติดตั้งเป็น Windows Service "SAMServer" เปิดอัตโนมัติเมื่อเปิดเครื่อง, restart เองเมื่อล่ม, เปิด Firewall พอร์ต
5) เปิดเบราว์เซอร์: http://<IP-Server>:8092   (ผู้ใช้เริ่มต้น admin / admin — เปลี่ยนรหัสผ่านทันที)

อัปเดตเวอร์ชัน: อัตโนมัติ (ตรวจทุก 6 ชม.) — ดาวน์โหลด Release ใหม่, ตรวจ checksum, สำรอง DB, สลับไฟล์, restart เอง
  ตรวจ/อัปเดตทันที:  sam-server.exe update
คำสั่งอื่น:  sam-server.exe reset-password admin รหัสใหม่   (หยุด service ก่อน)
Log: logs\sam.log
