import SwiftUI
import UIKit
import AVFoundation
import CoreMedia

enum DisplayScaleMode: Int, CaseIterable {
    case fill = 0       // Stretch to fill entire screen (zero black bars)
    case aspectFill = 1 // Edge-to-edge without stretching (slight crop)
    case fit = 2        // Exact original aspect ratio

    var label: String {
        switch self {
        case .fill: return "⛶ เต็มจอ"
        case .aspectFill: return "🖼️ ขยายเต็ม"
        case .fit: return "📐 สัดส่วนจริง"
        }
    }

    var gravity: AVLayerVideoGravity {
        switch self {
        case .fill: return .resize
        case .aspectFill: return .resizeAspectFill
        case .fit: return .resizeAspect
        }
    }

    func next() -> DisplayScaleMode {
        DisplayScaleMode(rawValue: (rawValue + 1) % DisplayScaleMode.allCases.count) ?? .fill
    }
}

enum TouchControlMode: Int, CaseIterable {
    case nativeTouch = 0 // True Windows Multi-Touch (InjectTouchInput: tap, scroll, window drag, pinch-zoom!)
    case trackpad = 1    // Relative mouse trackpad mode

    var label: String {
        switch self {
        case .nativeTouch: return "👆 ทัชจริง (Multi-Touch)"
        case .trackpad: return "🖱️ แทร็กแพด"
        }
    }

    func next() -> TouchControlMode {
        TouchControlMode(rawValue: (rawValue + 1) % TouchControlMode.allCases.count) ?? .nativeTouch
    }
}

/// Hardware-accelerated H.264 Annex-B renderer + zero-delay raw Multi-Touch engine.
final class H264LayerView: UIView {
    override class var layerClass: AnyClass {
        AVSampleBufferDisplayLayer.self
    }

    var displayLayer: AVSampleBufferDisplayLayer {
        layer as! AVSampleBufferDisplayLayer
    }

    private let decodeLock = NSLock()
    private var formatDesc: CMVideoFormatDescription?
    private var lastSps: Data?
    private var lastPps: Data?
    private var needsKeyframe: Bool = true
    var videoAspect: CGFloat = 16.0 / 10.0

    weak var client: UsbStreamClient?
    var touchMode: TouchControlMode = .nativeTouch
    var onToggleHud: (() -> Void)?

    // Stable pointer ID table (0..9) for true Windows Multi-Touch injection
    private var activeTouches: [ObjectIdentifier: UInt32] = [:]
    private var threeFingerTriggered: Bool = false
    private var trackpadLastPt: CGPoint?
    private var trackpadMoved: Bool = false

    var scaleMode: DisplayScaleMode = .fill {
        didSet {
            displayLayer.videoGravity = scaleMode.gravity
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        isMultipleTouchEnabled = true
        displayLayer.videoGravity = DisplayScaleMode.fill.gravity
        displayLayer.backgroundColor = UIColor.black.cgColor
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    // MARK: - Raw Multi-Touch Handling (Zero UIGestureRecognizer lag or conflicts!)

    private func normalizedPoint(_ pt: CGPoint) -> (Double, Double) {
        guard bounds.width > 0 && bounds.height > 0 else { return (0.5, 0.5) }

        if scaleMode == .fill {
            return (
                min(1, max(0, Double(pt.x / bounds.width))),
                min(1, max(0, Double(pt.y / bounds.height)))
            )
        }

        let boxAspect = bounds.width / bounds.height
        let renderW, renderH, offsetX, offsetY: CGFloat

        if scaleMode == .aspectFill {
            if boxAspect > videoAspect {
                renderW = bounds.width
                renderH = renderW / videoAspect
                offsetX = 0
                offsetY = (bounds.height - renderH) / 2
            } else {
                renderH = bounds.height
                renderW = renderH * videoAspect
                offsetX = (bounds.width - renderW) / 2
                offsetY = 0
            }
        } else {
            if boxAspect > videoAspect {
                renderH = bounds.height
                renderW = renderH * videoAspect
                offsetX = (bounds.width - renderW) / 2
                offsetY = 0
            } else {
                renderW = bounds.width
                renderH = renderW / videoAspect
                offsetX = 0
                offsetY = (bounds.height - renderH) / 2
            }
        }
        let nx = min(1, max(0, Double((pt.x - offsetX) / renderW)))
        let ny = min(1, max(0, Double((pt.y - offsetY) / renderH)))
        return (nx, ny)
    }

    private func allocatePointerId() -> UInt32 {
        let used = Set(activeTouches.values)
        for id in UInt32(0)..<UInt32(10) {
            if !used.contains(id) { return id }
        }
        return 0
    }

    private func dispatchNativeTouchFrame(event: UIEvent?, changedPhaseMap: [ObjectIdentifier: String]) {
        guard let allTouches = event?.allTouches else { return }

        var contacts: [[String: Any]] = []
        var idsToRemove: [ObjectIdentifier] = []

        for touch in allTouches {
            let key = ObjectIdentifier(touch)
            let phase: String
            if let explicit = changedPhaseMap[key] {
                phase = explicit
            } else {
                switch touch.phase {
                case .began: phase = "down"
                case .moved, .stationary: phase = "move"
                case .ended: phase = "up"
                default: phase = "cancel"
                }
            }

            let ptrId: UInt32
            if let existing = activeTouches[key] {
                ptrId = existing
            } else if phase == "down" {
                ptrId = allocatePointerId()
                activeTouches[key] = ptrId
            } else {
                continue
            }

            let (nx, ny) = normalizedPoint(touch.location(in: self))
            contacts.append([
                "id": Int(ptrId),
                "phase": phase,
                "x": nx,
                "y": ny
            ])

            if phase == "up" || phase == "cancel" {
                idsToRemove.append(key)
            }
        }

        for key in idsToRemove {
            activeTouches.removeValue(forKey: key)
        }

        if !contacts.isEmpty {
            client?.sendJSON([
                "type": "touch",
                "contacts": contacts
            ])
        }
    }

    private func cancelAllActiveContacts(event: UIEvent?) {
        guard !activeTouches.isEmpty else { return }
        var contacts: [[String: Any]] = []
        if let allTouches = event?.allTouches {
            for touch in allTouches {
                let key = ObjectIdentifier(touch)
                if let ptrId = activeTouches[key] {
                    let (nx, ny) = normalizedPoint(touch.location(in: self))
                    contacts.append(["id": Int(ptrId), "phase": "cancel", "x": nx, "y": ny])
                }
            }
        }
        activeTouches.removeAll()
        if !contacts.isEmpty {
            client?.sendJSON(["type": "touch", "contacts": contacts])
        }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let totalCount = event?.allTouches?.filter { $0.phase != .ended && $0.phase != .cancelled }.count ?? touches.count

        // 3-finger tap anywhere -> cleanly toggle HUD!
        if totalCount >= 3 {
            if !threeFingerTriggered {
                threeFingerTriggered = true
                cancelAllActiveContacts(event: event)
                onToggleHud?()
            }
            return
        }

        if touchMode == .trackpad {
            if let t = touches.first {
                trackpadLastPt = t.location(in: self)
                trackpadMoved = false
            }
            return
        }

        var map: [ObjectIdentifier: String] = [:]
        for t in touches { map[ObjectIdentifier(t)] = "down" }
        dispatchNativeTouchFrame(event: event, changedPhaseMap: map)
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        if threeFingerTriggered { return }

        if touchMode == .trackpad {
            let active = event?.allTouches?.filter { $0.phase != .ended && $0.phase != .cancelled } ?? []
            if active.count == 2, let t = touches.first, let last = trackpadLastPt {
                let pt = t.location(in: self)
                let dx = pt.x - last.x
                let dy = pt.y - last.y
                trackpadLastPt = pt
                trackpadMoved = true
                client?.sendJSON(["type": "scroll", "dx": Double(dx * 4.5), "dy": Double(dy * 5.5)])
            } else if let t = touches.first, let last = trackpadLastPt {
                let pt = t.location(in: self)
                let dx = pt.x - last.x
                let dy = pt.y - last.y
                if hypot(dx, dy) > 1.5 {
                    trackpadLastPt = pt
                    trackpadMoved = true
                    client?.sendJSON(["type": "mouse_rel", "dx": Double(dx * 1.8), "dy": Double(dy * 1.8)])
                }
            }
            return
        }

        var map: [ObjectIdentifier: String] = [:]
        for t in touches { map[ObjectIdentifier(t)] = "move" }
        dispatchNativeTouchFrame(event: event, changedPhaseMap: map)
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        let remaining = event?.allTouches?.filter { $0.phase != .ended && $0.phase != .cancelled }.count ?? 0
        if threeFingerTriggered {
            if remaining == 0 { threeFingerTriggered = false }
            return
        }

        if touchMode == .trackpad {
            if !trackpadMoved, let t = touches.first {
                let (nx, ny) = normalizedPoint(t.location(in: self))
                client?.sendJSON(["type": "mouse", "action": "click", "x": nx, "y": ny, "button": "left"])
            }
            if remaining == 0 {
                trackpadLastPt = nil
                trackpadMoved = false
            }
            return
        }

        var map: [ObjectIdentifier: String] = [:]
        for t in touches { map[ObjectIdentifier(t)] = "up" }
        dispatchNativeTouchFrame(event: event, changedPhaseMap: map)
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        threeFingerTriggered = false
        if touchMode == .trackpad {
            trackpadLastPt = nil
            trackpadMoved = false
            return
        }
        var map: [ObjectIdentifier: String] = [:]
        for t in touches { map[ObjectIdentifier(t)] = "cancel" }
        dispatchNativeTouchFrame(event: event, changedPhaseMap: map)
    }

    // MARK: - VideoToolbox Hardware H.264 Decoding

    /// Flushes the hardware decoder and forces a clean resync on the next IDR keyframe.
    func resetDecoder() {
        decodeLock.lock()
        formatDesc = nil
        lastSps = nil
        lastPps = nil
        needsKeyframe = true
        decodeLock.unlock()

        DispatchQueue.main.async { [weak self] in
            self?.displayLayer.flushAndRemoveImage()
        }
    }

    func enqueueAnnexB(isKeyframe: Bool, timestampUs: UInt64, data: Data) {
        decodeLock.lock()
        defer { decodeLock.unlock() }

        if needsKeyframe && !isKeyframe {
            return
        }

        let nals = splitAnnexBNALUs(data)
        if nals.isEmpty { return }

        var spsData: Data?
        var ppsData: Data?
        var vclNals: [Data] = []

        for nal in nals {
            guard let firstByte = nal.first else { continue }
            let nalType = firstByte & 0x1F
            switch nalType {
            case 7: spsData = nal
            case 8: ppsData = nal
            case 1, 5: vclNals.append(nal)
            default: break
            }
        }

        if let sps = spsData, let pps = ppsData {
            if sps != lastSps || pps != lastPps || formatDesc == nil {
                lastSps = sps
                lastPps = pps
                formatDesc = createFormatDescription(sps: sps, pps: pps)
                if let desc = formatDesc {
                    let dims = CMVideoFormatDescriptionGetDimensions(desc)
                    if dims.width > 0 && dims.height > 0 {
                        videoAspect = CGFloat(dims.width) / CGFloat(dims.height)
                    }
                }
            }
        }

        guard let desc = formatDesc, !vclNals.isEmpty else { return }
        if isKeyframe {
            needsKeyframe = false
        }

        var avccData = Data()
        for nal in vclNals {
            var lengthBE = UInt32(nal.count).bigEndian
            avccData.append(Data(bytes: &lengthBE, count: 4))
            avccData.append(nal)
        }

        var blockBuffer: CMBlockBuffer?
        let totalLen = avccData.count
        let allocStatus = CMBlockBufferCreateWithMemoryBlock(
            allocator: kCFAllocatorDefault,
            memoryBlock: nil,
            blockLength: totalLen,
            blockAllocator: kCFAllocatorDefault,
            customBlockSource: nil,
            offsetToData: 0,
            dataLength: totalLen,
            flags: 0,
            blockBufferOut: &blockBuffer
        )
        guard allocStatus == kCMBlockBufferNoErr, let block = blockBuffer else { return }

        let copyStatus = avccData.withUnsafeBytes { ptr -> OSStatus in
            guard let base = ptr.baseAddress else { return -1 }
            return CMBlockBufferReplaceDataBytes(
                with: base,
                blockBuffer: block,
                offsetIntoDestination: 0,
                dataLength: totalLen
            )
        }
        guard copyStatus == kCMBlockBufferNoErr else { return }

        var sampleBuffer: CMSampleBuffer?
        var sampleSize = totalLen
        var timing = CMSampleTimingInfo(
            duration: CMTime(value: 1, timescale: 60),
            presentationTimeStamp: CMTime(value: CMTimeValue(timestampUs), timescale: 1_000_000),
            decodeTimeStamp: .invalid
        )

        let sbStatus = CMSampleBufferCreateReady(
            allocator: kCFAllocatorDefault,
            dataBuffer: block,
            formatDescription: desc,
            sampleCount: 1,
            sampleTimingEntryCount: 1,
            sampleTimingArray: &timing,
            sampleSizeEntryCount: 1,
            sampleSizeArray: &sampleSize,
            sampleBufferOut: &sampleBuffer
        )
        guard sbStatus == noErr, let sb = sampleBuffer else { return }

        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: true) {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(
                dict,
                Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                Unmanaged.passUnretained(kCFBooleanTrue).toOpaque()
            )
        }

        DispatchQueue.main.async { [weak self] in
            guard let self = self else { return }
            if self.displayLayer.status == .failed {
                self.displayLayer.flush()
                self.resetDecoder()
                return
            }
            self.displayLayer.enqueue(sb)
        }
    }

    private func createFormatDescription(sps: Data, pps: Data) -> CMVideoFormatDescription? {
        var desc: CMVideoFormatDescription?
        let status = sps.withUnsafeBytes { spsRaw -> OSStatus in
            pps.withUnsafeBytes { ppsRaw -> OSStatus in
                guard let spsPtr = spsRaw.bindMemory(to: UInt8.self).baseAddress,
                      let ppsPtr = ppsRaw.bindMemory(to: UInt8.self).baseAddress else {
                    return -1
                }
                let paramPointers: [UnsafePointer<UInt8>] = [spsPtr, ppsPtr]
                let paramSizes: [Int] = [sps.count, pps.count]
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault,
                    parameterSetCount: 2,
                    parameterSetPointers: paramPointers,
                    parameterSetSizes: paramSizes,
                    nalUnitHeaderLength: 4,
                    formatDescriptionOut: &desc
                )
            }
        }
        return status == noErr ? desc : nil
    }

    private func splitAnnexBNALUs(_ data: Data) -> [Data] {
        var result: [Data] = []
        let bytes = [UInt8](data)
        let count = bytes.count
        var i = 0
        var nalStart = -1

        while i < count {
            var scLen = 0
            if i + 2 < count && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 1 {
                scLen = 3
            } else if i + 3 < count && bytes[i] == 0 && bytes[i + 1] == 0 && bytes[i + 2] == 0 && bytes[i + 3] == 1 {
                scLen = 4
            }

            if scLen > 0 {
                if nalStart >= 0 && i > nalStart {
                    result.append(Data(bytes[nalStart..<i]))
                }
                nalStart = i + scLen
                i += scLen
            } else {
                i += 1
            }
        }
        if nalStart >= 0 && count > nalStart {
            result.append(Data(bytes[nalStart..<count]))
        }
        return result
    }
}

/// SwiftUI wrapper for `H264LayerView`.
struct NativeDisplayRepresentable: UIViewRepresentable {
    @ObservedObject var client: UsbStreamClient
    var scaleMode: DisplayScaleMode
    var touchMode: TouchControlMode
    var resetToken: Int
    var onToggleHud: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    func makeUIView(context: Context) -> H264LayerView {
        let view = H264LayerView()
        view.client = client
        view.scaleMode = scaleMode
        view.touchMode = touchMode
        view.onToggleHud = onToggleHud
        context.coordinator.lastResetToken = resetToken

        client.onVideoFrame = { isKey, tsUs, annexB in
            view.enqueueAnnexB(isKeyframe: isKey, timestampUs: tsUs, data: annexB)
        }
        client.onConnectionReset = {
            view.resetDecoder()
        }
        return view
    }

    func updateUIView(_ uiView: H264LayerView, context: Context) {
        uiView.client = client
        uiView.scaleMode = scaleMode
        uiView.touchMode = touchMode
        uiView.onToggleHud = onToggleHud
        if context.coordinator.lastResetToken != resetToken {
            context.coordinator.lastResetToken = resetToken
            uiView.resetDecoder()
        }
    }

    final class Coordinator {
        var lastResetToken: Int = 0
    }
}
