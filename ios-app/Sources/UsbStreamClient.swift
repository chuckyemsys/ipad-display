import Foundation
import Network
import Combine

/// Listens on TCP port 8766 for direct USB-C connections from the Rust host via Apple `usbmuxd`.
/// Zero Wi-Fi, zero IP configuration — just plug in the USB-C cable!
final class UsbStreamClient: ObservableObject {
    @Published var isConnected: Bool = false
    @Published var transportLabel: String = "USB-C DIRECT"
    @Published var videoWidth: Int = 1920
    @Published var videoHeight: Int = 1200
    @Published var fps: Int = 0
    @Published var latencyMs: Int = 0
    @Published var encoderName: String = ""
    @Published var statusText: String = "รอเสียบสาย USB-C เข้าคอมพิวเตอร์..."

    /// Callback invoked on a dedicated high-priority queue whenever a complete H.264 Annex-B frame arrives.
    var onVideoFrame: ((_ isKeyframe: Bool, _ timestampUs: UInt64, _ annexB: Data) -> Void)?
    /// Callback invoked whenever the connection resets or resumes so the decoder flushes cleanly.
    var onConnectionReset: (() -> Void)?

    private let listenPort: NWEndpoint.Port = 8766
    private let queue = DispatchQueue(label: "com.ipaddisplay.usb", qos: .userInteractive)
    private var listener: NWListener?
    private var listenerState: NWListener.State = .cancelled
    private var activeConn: NWConnection?
    private var frameCounter: Int = 0
    private var lastFrameTime: Date = .distantPast
    private var statsTimer: Timer?

    func start() {
        startListener()
        DispatchQueue.main.async {
            self.statsTimer?.invalidate()
            self.statsTimer = Timer.scheduledTimer(withTimeInterval: 1.0, repeats: true) { [weak self] _ in
                guard let self = self else { return }
                self.fps = self.frameCounter
                self.frameCounter = 0
                if self.isConnected {
                    let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
                    self.sendJSON(["type": "ping", "t": nowMs])
                }
            }
        }
    }

    func stop() {
        statsTimer?.invalidate()
        activeConn?.cancel()
        activeConn = nil
        listener?.cancel()
        listener = nil
    }

    /// Called whenever the iPad app returns from background (`scenePhase == .active`).
    /// Resets the hardware decoder, requests an instant keyframe, and restarts the USB listener if iOS suspended it.
    func handleAppBecameActive() {
        onConnectionReset?()
        queue.async { [weak self] in
            guard let self = self else { return }
            let staleConn = Date().timeIntervalSince(self.lastFrameTime) > 3.0
            if let conn = self.activeConn, conn.state == .ready, !staleConn {
                self.sendJSON(["type": "request_keyframe"])
                return
            }

            // If connection went stale while screen was locked, close it so PC reconnects cleanly
            if staleConn && self.activeConn != nil {
                self.activeConn?.cancel()
                self.activeConn = nil
                DispatchQueue.main.async {
                    self.isConnected = false
                    self.fps = 0
                    self.statusText = "กำลังเชื่อมต่อสาย USB-C ใหม่..."
                }
            }

            // Restart NWListener if it is not actively .ready (e.g. .waiting/.failed/.cancelled after iPad lock)
            let isReady: Bool
            if case .ready = self.listenerState {
                isReady = (self.listener != nil)
            } else {
                isReady = false
            }

            if !isReady {
                self.forceRestartListener()
            }
        }
    }

    /// Cleanly tears down and restarts the USB-C listener (also wired to manual Reconnect button).
    func forceRestartListener() {
        queue.async { [weak self] in
            guard let self = self else { return }
            self.activeConn?.cancel()
            self.activeConn = nil
            self.listener?.cancel()
            self.listener = nil
            self.listenerState = .cancelled
            DispatchQueue.main.async {
                self.isConnected = false
                self.fps = 0
                self.statusText = "กำลังรีเซ็ตพอร์ต USB-C..."
            }
            self.queue.asyncAfter(deadline: .now() + 0.35) { [weak self] in
                self?.startListener()
            }
        }
    }

    private func startListener() {
        if listener != nil {
            switch listenerState {
            case .ready, .setup, .waiting:
                return
            default:
                break
            }
        }
        do {
            let params = NWParameters.tcp
            params.allowLocalEndpointReuse = true
            if let tcpOpts = params.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options {
                tcpOpts.noDelay = true
                tcpOpts.enableKeepalive = true
            }
            let listener = try NWListener(using: params, on: listenPort)
            self.listenerState = .setup
            listener.stateUpdateHandler = { [weak self] state in
                guard let self = self else { return }
                self.listenerState = state
                DispatchQueue.main.async {
                    switch state {
                    case .ready:
                        self.statusText = "พร้อมรับสาย USB-C (เปิดโปรแกรมบนคอมแล้วเสียบสายได้เลย)"
                    case .failed(let err):
                        self.statusText = "กำลังรีสตาร์ทพอร์ต USB... (\(err.localizedDescription))"
                        self.queue.asyncAfter(deadline: .now() + 0.5) { [weak self] in
                            self?.listener?.cancel()
                            self?.listener = nil
                            self?.startListener()
                        }
                    default:
                        break
                    }
                }
            }
            listener.newConnectionHandler = { [weak self] conn in
                self?.acceptConnection(conn)
            }
            listener.start(queue: queue)
            self.listener = listener
        } catch {
            DispatchQueue.main.async {
                self.statusText = "ไม่สามารถเปิดพอร์ต USB 8766 ได้: \(error.localizedDescription)"
            }
        }
    }

    private func acceptConnection(_ conn: NWConnection) {
        // Replace any previous connection cleanly
        activeConn?.cancel()
        activeConn = conn
        onConnectionReset?()

        conn.stateUpdateHandler = { [weak self] state in
            guard let self = self else { return }
            switch state {
            case .ready:
                DispatchQueue.main.async {
                    self.isConnected = true
                    self.transportLabel = "USB-C DIRECT"
                    self.statusText = "เชื่อมต่อผ่านสาย USB-C แล้ว"
                }
                self.readNextPacket(on: conn)
            case .failed, .cancelled:
                DispatchQueue.main.async {
                    if self.activeConn === conn {
                        self.isConnected = false
                        self.fps = 0
                        self.statusText = "สาย USB-C หลุด — เสียบสายใหม่เพื่อเชื่อมอัตโนมัติ"
                    }
                }
            default:
                break
            }
        }
        conn.start(queue: queue)
    }

    /// Reads 5-byte binary header: [kind: u8][len: u32 LE], followed by `len` payload bytes.
    private func readNextPacket(on conn: NWConnection) {
        conn.receive(minimumIncompleteLength: 5, maximumLength: 5) { [weak self] data, _, isComplete, error in
            guard let self = self else { return }
            if let error = error {
                conn.cancel()
                _ = error
                return
            }
            guard let header = data, header.count == 5 else {
                if isComplete { conn.cancel() }
                return
            }

            let kind = header[header.startIndex]
            let payloadLen = Int(header.withUnsafeBytes { raw -> UInt32 in
                raw.loadUnaligned(fromByteOffset: 1, as: UInt32.self).littleEndian
            })

            if payloadLen <= 0 || payloadLen > 16 * 1024 * 1024 {
                conn.cancel()
                return
            }

            self.readExact(on: conn, length: payloadLen) { [weak self] payload in
                guard let self = self else { return }
                self.handlePacket(kind: kind, payload: payload)
                self.readNextPacket(on: conn)
            }
        }
    }

    private func readExact(on conn: NWConnection, length: Int, accumulated: Data = Data(), completion: @escaping (Data) -> Void) {
        let remaining = length - accumulated.count
        conn.receive(minimumIncompleteLength: 1, maximumLength: remaining) { [weak self] chunk, _, isComplete, error in
            guard let self = self else { return }
            if error != nil {
                conn.cancel()
                return
            }
            var buffer = accumulated
            if let chunk = chunk {
                buffer.append(chunk)
            }
            if buffer.count >= length {
                completion(buffer)
            } else if isComplete {
                conn.cancel()
            } else {
                self.readExact(on: conn, length: length, accumulated: buffer, completion: completion)
            }
        }
    }

    private func handlePacket(kind: UInt8, payload: Data) {
        switch kind {
        case 0x01, 0x02:
            // VideoPacket wire format: [pkt_type: u8][ts_us: u64 LE][annexb_bytes...]
            guard payload.count > 9 else { return }
            let isKey = (kind == 0x01)
            let tsUs = payload.withUnsafeBytes { raw -> UInt64 in
                raw.loadUnaligned(fromByteOffset: 1, as: UInt64.self).littleEndian
            }
            let annexB = payload.subdata(in: 9..<payload.count)
            frameCounter += 1
            lastFrameTime = Date()
            onVideoFrame?(isKey, tsUs, annexB)

        case 0x03:
            // Meta JSON
            if let obj = try? JSONSerialization.jsonObject(with: payload) as? [String: Any] {
                DispatchQueue.main.async {
                    if let w = obj["width"] as? Int { self.videoWidth = w }
                    if let h = obj["height"] as? Int { self.videoHeight = h }
                    if let enc = obj["encoder"] as? String { self.encoderName = enc }
                }
            }

        case 0x04:
            // Pong JSON
            if let obj = try? JSONSerialization.jsonObject(with: payload) as? [String: Any],
               let sentMs = obj["t"] as? UInt64 {
                let nowMs = UInt64(Date().timeIntervalSince1970 * 1000)
                let rtt = nowMs > sentMs ? Int(nowMs - sentMs) : 1
                DispatchQueue.main.async {
                    self.latencyMs = max(1, rtt / 2)
                }
            }

        default:
            break
        }
    }

    /// Sends a length-prefixed UTF-8 JSON message back to the Rust host over the USB-C socket.
    func sendJSON(_ dict: [String: Any]) {
        guard let conn = activeConn,
              let jsonData = try? JSONSerialization.data(withJSONObject: dict) else { return }
        var lenLE = UInt32(jsonData.count).littleEndian
        var packet = Data(bytes: &lenLE, count: 4)
        packet.append(jsonData)
        conn.send(content: packet, completion: .contentProcessed { _ in })
    }
}
