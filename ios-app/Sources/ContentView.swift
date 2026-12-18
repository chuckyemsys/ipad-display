import SwiftUI

struct ContentView: View {
    @Environment(\.scenePhase) private var scenePhase
    @StateObject private var client = UsbStreamClient()
    @State private var scaleMode: DisplayScaleMode = .fill
    @State private var touchMode: TouchControlMode = .nativeTouch
    @State private var showHud: Bool = false
    @State private var showKeyboardSheet: Bool = false
    @State private var keyboardText: String = ""
    @State private var resetToken: Int = 0

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()

            NativeDisplayRepresentable(
                client: client,
                scaleMode: scaleMode,
                touchMode: touchMode,
                resetToken: resetToken,
                onToggleHud: {
                    withAnimation(.easeInOut(duration: 0.2)) {
                        showHud.toggle()
                    }
                }
            )
            .ignoresSafeArea(.all, edges: .all)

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
                    Text("เสียบสาย USB-C เข้าคอม Windows / Linux ที่รัน ipad-display\nแตะ 1 นิ้ว = คลิก • ปัด 1 นิ้ว = เลื่อนหน้าจอ • แตะ 3 นิ้ว = เปิด/ซ่อนแถบควบคุม")
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .padding(.horizontal, 40)
                    Button(action: {
                        resetToken += 1
                        client.forceRestartListener()
                    }) {
                        Label("เชื่อมต่อใหม่ (Reconnect USB)", systemImage: "arrow.clockwise")
                            .font(.subheadline.bold())
                            .padding(.horizontal, 18)
                            .padding(.vertical, 10)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(.cyan)
                }
                .padding(32)
                .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 24))
            }

            // Floating HUD Pill (hidden by default once connected — tap 3 fingers or subtle corner dot to toggle)
            VStack {
                if showHud {
                    HStack(spacing: 10) {
                        HStack(spacing: 6) {
                            Circle()
                                .fill(client.isConnected ? Color.green : Color.orange)
                                .frame(width: 8, height: 8)
                            Text(client.isConnected
                                 ? "🔌 \(client.transportLabel) • \(client.fps) FPS • \(client.latencyMs)ms"
                                 : "รอสาย USB-C...")
                                .font(.caption.bold())
                                .foregroundStyle(.white)
                        }
                        .padding(.horizontal, 10)
                        .padding(.vertical, 6)
                        .background(Color.white.opacity(0.1), in: Capsule())

                        Button(action: { touchMode = touchMode.next() }) {
                            Text(touchMode.label)
                                .font(.caption.bold())
                                .padding(.horizontal, 10)
                                .padding(.vertical, 6)
                                .background(Color.blue.opacity(0.75), in: Capsule())
                        }

                        Button(action: { scaleMode = scaleMode.next() }) {
                            Text(scaleMode.label)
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

                        Button(action: {
                            withAnimation(.easeInOut(duration: 0.2)) { showHud = false }
                        }) {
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
                } else if client.isConnected {
                    // Generous 48x48pt tap area placed cleanly inside safe visual corner (3-finger tap also toggles HUD!)
                    HStack {
                        Spacer()
                        Button(action: {
                            withAnimation(.easeInOut(duration: 0.2)) { showHud = true }
                        }) {
                            ZStack {
                                Color.clear
                                    .frame(width: 48, height: 48)
                                Circle()
                                    .fill(Color.black.opacity(0.35))
                                    .frame(width: 32, height: 32)
                                    .overlay(
                                        Image(systemName: "ellipsis")
                                            .font(.system(size: 13, weight: .bold))
                                            .foregroundStyle(.white.opacity(0.85))
                                    )
                            }
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .padding(.top, 16)
                        .padding(.trailing, 16)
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
        .onChange(of: scenePhase) { newPhase in
            if newPhase == .active {
                resetToken += 1
                client.handleAppBecameActive()
            }
        }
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
