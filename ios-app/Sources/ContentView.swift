import SwiftUI

struct ContentView: View {
    @StateObject private var client = UsbStreamClient()
    @State private var fitMode: Bool = true
    @State private var trackpadMode: Bool = false
    @State private var showHud: Bool = true
    @State private var showKeyboardSheet: Bool = false
    @State private var keyboardText: String = ""

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            NativeDisplayRepresentable(
                client: client,
                fitMode: fitMode,
                trackpadMode: trackpadMode
            )
            .ignoresSafeArea()

            // Waiting for USB-C overlay
            if !client.isConnected {
                VStack(spacing: 18) {
                    Image(systemName: "cable.connector")
                        .font(.system(size: 56, weight: .light))
                        .foregroundStyle(.cyan)
                    Text("iPad Display (USB-C Direct)")
                        .font(.title2.bold())
                        .foregroundStyle(.white)
                    Text(client.statusText)
                        .font(.subheadline)
                        .foregroundStyle(.gray)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 32)
                    Text("เสียบสาย USB-C เข้าคอม Windows / Linux ที่รัน ipad-display\nจะเชื่อมต่อภาพ 60fps อัตโนมัติโดยไม่ต้องใช้ Wi-Fi")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 40)
                }
                .padding(32)
                .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 24))
            }

            // Floating HUD Pill
            VStack {
                if showHud {
                    HStack(spacing: 10) {
                        HStack(spacing: 6) {
                            Circle()
                                .fill(client.isConnected ? Color.green : Color.orange)
                                .frame(width: 8, height: 8)
                            Text(client.isConnected
                                 ? "🔌 \(client.transportLabel) • \(client.fps) FPS • \(client.latencyMs)ms • \(client.videoWidth)×\(client.videoHeight)"
                                 : "รอสาย USB-C...")
                                .font(.caption.bold())
                                .foregroundStyle(.white)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(Color.white.opacity(0.1), in: Capsule())

                        Button(action: { trackpadMode.toggle() }) {
                            Text(trackpadMode ? "🖱️ แทร็กแพด" : "👆 ทัชตรง")
                                .font(.caption.bold())
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(trackpadMode ? Color.white.opacity(0.15) : Color.blue.opacity(0.7), in: Capsule())
                        }

                        Button(action: { fitMode.toggle() }) {
                            Text(fitMode ? "📐 Fit" : "⛶ Fill")
                                .font(.caption.bold())
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(Color.white.opacity(0.15), in: Capsule())
                        }

                        Button(action: { showKeyboardSheet.toggle() }) {
                            Text("⌨️")
                                .font(.caption.bold())
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(Color.white.opacity(0.15), in: Capsule())
                        }

                        Button(action: { showHud = false }) {
                            Image(systemName: "xmark")
                                .font(.caption.bold())
                                .padding(7)
                                .background(Color.white.opacity(0.15), in: Circle())
                        }
                    }
                    .foregroundStyle(.white)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.ultraThinMaterial, in: Capsule())
                    .padding(.top, 12)
                } else {
                    HStack {
                        Spacer()
                        Button(action: { showHud = true }) {
                            Image(systemName: "line.3.horizontal")
                                .font(.caption.bold())
                                .foregroundStyle(.white.opacity(0.8))
                                .padding(10)
                                .background(.ultraThinMaterial, in: Circle())
                        }
                        .padding(.top, 10)
                        .padding(.trailing, 14)
                    }
                }
                Spacer()

                // Compact On-Screen Keyboard bar
                if showKeyboardSheet {
                    HStack(spacing: 8) {
                        TextField("พิมพ์ข้อความส่งไปที่คอม (รองรับภาษาไทย/อังกฤษ)...", text: $keyboardText)
                            .textFieldStyle(.roundedBorder)
                            .onSubmit {
                                sendTypedText(includeEnter: true)
                            }
                        Button("ส่ง") { sendTypedText(includeEnter: false) }
                            .buttonStyle(.borderedProminent)
                        Button("⌫") { client.sendJSON(["type": "key", "key": "Backspace"]) }
                            .buttonStyle(.bordered)
                        Button("Esc") { client.sendJSON(["type": "key", "key": "Escape"]) }
                            .buttonStyle(.bordered)
                        Button("ปิด") { showKeyboardSheet = false }
                            .buttonStyle(.bordered)
                    }
                    .padding(12)
                    .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 16))
                    .padding(.horizontal, 16)
                    .padding(.bottom, 12)
                }
            }
        }
        .onAppear { client.start() }
        .onDisappear { client.stop() }
    }

    private func sendTypedText(includeEnter: Bool) {
        if !keyboardText.isEmpty {
            client.sendJSON(["type": "text", "text": keyboardText])
            keyboardText = ""
        }
        if includeEnter {
            client.sendJSON(["type": "key", "key": "Enter"])
        }
    }
}
