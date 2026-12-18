# iPad Display (Rust Ultra-Low-Latency 60fps)

โปรแกรมทำ **จอแยก (Extended Display)** จากคอมพิวเตอร์ **Windows / Linux** ไปยัง **iPad** แบบลื่น 60fps+, ตัวหนังสือคมชัด, รองรับ **ทัชสกรีนเต็มรูปแบบ**, เขียนฝั่ง Host ด้วย **Rust** (Single Binary เบาและไม่มี GC pause) และฝั่ง iPad ใช้งานผ่าน **Safari / PWA (WebCodecs Hardware H.264)** โดยไม่ต้องมี Mac หรือ Xcode

## จุดเด่น
- **Rust Backend + Hardware H.264 Encoding:** ตรวจจับและทดสอบการ์ดจออัตโนมัติ (AMD AMF / Intel QuickSync / NVIDIA NVENC / Windows MF / Linux VA-API / x264)
- **Zero-Latency Framing:** แปลงสตรีม H.264 Annex-B เป็นเฟรมพร้อมแคช SPS/PPS + Keyframe ใน Rust และมีระบบ Drop-on-Lag ไม่ให้ภาพหน่วงสะสม
- **ทัชสกรีน iPad เต็มรูปแบบ:**
  - แตะ 1 นิ้ว = คลิกซ้าย | แตะ 2 ครั้ง = ดับเบิลคลิก
  - กดค้าง 1 นิ้ว หรือ แตะ 2 นิ้ว = คลิกขวา
  - ลาก 1 นิ้ว = ลากหน้าต่าง / คลุมข้อความ
  - ลาก 2 นิ้ว = เลื่อนหน้าจอ (Scroll แนวตั้ง/แนวนอน)
  - รองรับคีย์บอร์ด iPad (พิมพ์ภาษาไทย/อังกฤษได้) และโหมดสลับเป็น Trackpad
- **USB-C Priority:** ตรวจจับและจัดอันดับอินเทอร์เฟซสาย **USB-C Tethering / USB Ethernet** เป็นอันดับแรก พร้อม QR Code บนหน้าจอ Host Dashboard
- **PWA เต็มจอไร้ขอบ:** กด *Share → Add to Home Screen* บน Safari เพื่อเปิดเต็มจอเหมือนแอป Native

---

## วิธีรันใช้งาน

### บน Windows
1. ต้องมี `ffmpeg` ใน PATH (ถ้าใช้คำสั่งติดตั้งจากโปรเจกต์นี้ ติดตั้งให้เรียบร้อยแล้ว)
2. รันโปรแกรม:
   ```powershell
   .\target\release\ipad-display.exe
   ```
   *(หรือรันพร้อมกำหนดค่าเอง เช่น `.\target\release\ipad-display.exe --fps 60 --bitrate 16 --port 8765`)*
3. เปิด Firewall พอร์ต `8765` (รัน PowerShell แบบ Administrator):
   ```powershell
   .\scripts\setup-windows-virtual-display.ps1
   ```
4. สแกน QR Code จากหน้า **Host Dashboard** (`http://localhost:8765/host`) ด้วยกล้อง iPad

### บน Linux (Ubuntu / Arch / Fedora)
1. ติดตั้ง dependencies:
   ```bash
   sudo apt install ffmpeg xdotool x11-xserver-utils
   ```
2. คอมไพล์และรัน:
   ```bash
   cargo build --release
   ./target/release/ipad-display
   ```

---

## การทำ "จอแยกจริง" (Extended Display)
- **Windows:** ติดตั้ง [Virtual Display Driver (Open-Source IDD)](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases) เพื่อเพิ่มจอจำลองตามความละเอียดจริงของ iPad (เช่น `2360×1640`, `2388×1668` @ 60Hz) แล้วกด `Win + P` เลือก **Extend** → กดปุ่ม **"ตรวจหาจอใหม่"** ในหน้า Host Dashboard
- **Linux:** รัน `./scripts/setup-linux-virtual-display.sh 2360 1640 60`

## การเชื่อมต่อผ่านสาย USB-C (แบบ Native เหมือน Duet Display — ไม่ต้องใช้ Wi-Fi!)
โปรเจกต์นี้มีทั้ง **ตัวรับ-ส่ง `usbmuxd` ฝั่ง Rust** และ **แอป Native iPadOS (`ios-app/`)** ที่ใช้ Apple VideoToolbox + `AVSampleBufferDisplayLayer` (ลื่น 60/120fps, ดีเลย์ต่ำสุด ~5–12ms, ไม่ต้องใช้ Wi-Fi และชาร์จไฟไปพร้อมกัน):

### วิธี Build ไฟล์ `iPadDisplay.ipa` ลง iPad จากเครื่อง Windows (ไม่ต้องมี Mac!)
1. อัปโหลดโฟลเดอร์โปรเจกต์นี้ขึ้น **GitHub Repository** (แบบ Public หรือ Private ฟรี)
2. เข้าแท็บ **Actions** → เลือก workflow **`Build Native iPadOS IPA`** → กด **Run workflow** (ใช้เวลา ~2 นาทีบนเครื่อง macOS ฟรีของ GitHub)
3. ดาวน์โหลดไฟล์ **`iPadDisplay.ipa`** จาก Artifacts
4. ติดตั้งลง iPad ผ่านสาย USB-C บน Windows ด้วย **[Sideloadly](https://sideloadly.io/)** หรือ **[AltStore / SideStore](https://altstore.io/)** โดยใช้ Apple ID ฟรีของคุณ
5. เปิดแอป **iPad Display** บน iPad แล้วเสียบสาย USB-C เข้าคอมที่รัน `ipad-display.exe` → ภาพจะเชื่อมอัตโนมัติทันที!

*(หากมีเครื่อง Mac: เข้าโฟลเดอร์ `ios-app/` แล้วรัน `xcodegen generate && open iPadDisplay.xcodeproj` กด Run ลง iPad ได้เลย)*

### โหมดสำรอง (Wi-Fi / Safari PWA)
หากไม่ได้เสียบสาย USB-C หรือยังไม่ได้ลงแอป Native สามารถเปิด Safari บน iPad สแกน QR Code จากหน้า Host Dashboard (`http://localhost:8765/host`) ใช้งานได้ทันทีเช่นกัน
