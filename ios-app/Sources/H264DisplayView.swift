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

/// Hardware-accelerated H.264 Annex-B renderer using Apple's `AVSampleBufferDisplayLayer` (VideoToolbox).
/// Achieves zero-copy Metal compositing at 60/120Hz with ultra-low latency.
final class H264LayerView: UIView {
    override class var layerClass: AnyClass {
        AVSampleBufferDisplayLayer.self
    }

    var displayLayer: AVSampleBufferDisplayLayer {
        layer as! AVSampleBufferDisplayLayer
    }

    private var formatDesc: CMVideoFormatDescription?
    private var lastSps: Data?
    private var lastPps: Data?
    var videoAspect: CGFloat = 16.0 / 10.0

    var scaleMode: DisplayScaleMode = .fill {
        didSet {
            displayLayer.videoGravity = scaleMode.gravity
        }
    }

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        displayLayer.videoGravity = DisplayScaleMode.fill.gravity
        displayLayer.backgroundColor = UIColor.black.cgColor
    }

    required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    /// Feeds one complete Annex-B Access Unit into Apple's hardware VideoToolbox pipeline.
    func enqueueAnnexB(isKeyframe: Bool, timestampUs: UInt64, data: Data) {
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

        // Convert Annex-B VCL NALUs into AVCC (4-byte big-endian length prefix)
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

        // Display immediately with ZERO frame-reordering buffer!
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

/// SwiftUI wrapper combining `H264LayerView` with Native Multi-Touch & Apple Pencil gestures.
struct NativeDisplayRepresentable: UIViewRepresentable {
    @ObservedObject var client: UsbStreamClient
    var scaleMode: DisplayScaleMode
    var trackpadMode: Bool
    var onToggleHud: () -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(client: client, scaleMode: scaleMode, trackpadMode: trackpadMode, onToggleHud: onToggleHud)
    }

    func makeUIView(context: Context) -> H264LayerView {
        let view = H264LayerView()
        view.isMultipleTouchEnabled = true
        view.scaleMode = scaleMode
        context.coordinator.layerView = view

        client.onVideoFrame = { isKey, tsUs, annexB in
            view.enqueueAnnexB(isKeyframe: isKey, timestampUs: tsUs, data: annexB)
        }

        // 1-finger Tap -> Instant Left Click (Windows handles rapid 2nd click as double-click natively — zero 300ms delay!)
        let tap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleTap(_:)))

        // 2-finger Tap -> Right Click
        let twoTap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleTwoFingerTap(_:)))
        twoTap.numberOfTouchesRequired = 2

        // 3-finger Tap -> Show/Hide HUD controls
        let threeTap = UITapGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleThreeFingerTap(_:)))
        threeTap.numberOfTouchesRequired = 3

        // 1-finger Long Press -> Right Click
        let longPress = UILongPressGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleLongPress(_:)))
        longPress.minimumPressDuration = 0.45
        longPress.allowableMovement = 14

        // 1-finger Pan -> Deliberate Drag (only starts after 16pt deadzone so normal taps never drag-select!)
        let pan1 = UIPanGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleOneFingerPan(_:)))
        pan1.minimumNumberOfTouches = 1
        pan1.maximumNumberOfTouches = 1

        // 2-finger Pan -> Smooth Scroll
        let pan2 = UIPanGestureRecognizer(target: context.coordinator, action: #selector(Coordinator.handleTwoFingerPan(_:)))
        pan2.minimumNumberOfTouches = 2
        pan2.maximumNumberOfTouches = 2

        view.addGestureRecognizer(tap)
        view.addGestureRecognizer(twoTap)
        view.addGestureRecognizer(threeTap)
        view.addGestureRecognizer(longPress)
        view.addGestureRecognizer(pan1)
        view.addGestureRecognizer(pan2)

        return view
    }

    func updateUIView(_ uiView: H264LayerView, context: Context) {
        uiView.scaleMode = scaleMode
        context.coordinator.scaleMode = scaleMode
        context.coordinator.trackpadMode = trackpadMode
        context.coordinator.onToggleHud = onToggleHud
    }

    final class Coordinator: NSObject {
        let client: UsbStreamClient
        var scaleMode: DisplayScaleMode
        var trackpadMode: Bool
        var onToggleHud: () -> Void
        weak var layerView: H264LayerView?
        private var panStartPoint: CGPoint = .zero
        private var panDragStarted: Bool = false
        private let dragDeadzonePt: CGFloat = 16.0

        init(client: UsbStreamClient, scaleMode: DisplayScaleMode, trackpadMode: Bool, onToggleHud: @escaping () -> Void) {
            self.client = client
            self.scaleMode = scaleMode
            self.trackpadMode = trackpadMode
            self.onToggleHud = onToggleHud
        }

        private func normalizedPoint(_ pt: CGPoint) -> (Double, Double) {
            guard let view = layerView else { return (0.5, 0.5) }
            let bounds = view.bounds
            guard bounds.width > 0 && bounds.height > 0 else { return (0.5, 0.5) }

            if scaleMode == .fill {
                return (
                    min(1, max(0, Double(pt.x / bounds.width))),
                    min(1, max(0, Double(pt.y / bounds.height)))
                )
            }

            let videoAspect = view.videoAspect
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
                // .fit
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

        @objc func handleThreeFingerTap(_ g: UITapGestureRecognizer) {
            onToggleHud()
        }

        @objc func handleTap(_ g: UITapGestureRecognizer) {
            let (nx, ny) = normalizedPoint(g.location(in: layerView))
            client.sendJSON(["type": "mouse", "action": "click", "x": nx, "y": ny, "button": "left"])
        }

        @objc func handleTwoFingerTap(_ g: UITapGestureRecognizer) {
            let (nx, ny) = normalizedPoint(g.location(in: layerView))
            client.sendJSON(["type": "mouse", "action": "click", "x": nx, "y": ny, "button": "right"])
        }

        @objc func handleLongPress(_ g: UILongPressGestureRecognizer) {
            guard g.state == .began else { return }
            let (nx, ny) = normalizedPoint(g.location(in: layerView))
            client.sendJSON(["type": "mouse", "action": "click", "x": nx, "y": ny, "button": "right"])
        }

        @objc func handleOneFingerPan(_ g: UIPanGestureRecognizer) {
            let pt = g.location(in: layerView)
            if trackpadMode {
                let delta = g.translation(in: layerView)
                g.setTranslation(.zero, in: layerView)
                client.sendJSON(["type": "mouse_rel", "dx": Double(delta.x * 1.8), "dy": Double(delta.y * 1.8)])
            } else {
                switch g.state {
                case .began:
                    panStartPoint = pt
                    panDragStarted = false
                case .changed:
                    let dist = hypot(pt.x - panStartPoint.x, pt.y - panStartPoint.y)
                    if !panDragStarted && dist >= dragDeadzonePt {
                        panDragStarted = true
                        let (sx, sy) = normalizedPoint(panStartPoint)
                        client.sendJSON(["type": "mouse", "action": "down", "x": sx, "y": sy, "button": "left"])
                    }
                    if panDragStarted {
                        let (nx, ny) = normalizedPoint(pt)
                        client.sendJSON(["type": "mouse", "action": "move", "x": nx, "y": ny, "button": "left"])
                    }
                case .ended:
                    if panDragStarted {
                        let (nx, ny) = normalizedPoint(pt)
                        client.sendJSON(["type": "mouse", "action": "up", "x": nx, "y": ny, "button": "left"])
                    } else {
                        // Finger moved slightly (<16pt) without intending to drag -> clean single click!
                        let (sx, sy) = normalizedPoint(panStartPoint)
                        client.sendJSON(["type": "mouse", "action": "click", "x": sx, "y": sy, "button": "left"])
                    }
                    panDragStarted = false
                case .cancelled:
                    if panDragStarted {
                        let (nx, ny) = normalizedPoint(pt)
                        client.sendJSON(["type": "mouse", "action": "up", "x": nx, "y": ny, "button": "left"])
                    }
                    panDragStarted = false
                default:
                    break
                }
            }
        }

        @objc func handleTwoFingerPan(_ g: UIPanGestureRecognizer) {
            let delta = g.translation(in: layerView)
            g.setTranslation(.zero, in: layerView)
            let (nx, ny) = normalizedPoint(g.location(in: layerView))
            client.sendJSON([
                "type": "scroll",
                "dx": Double(delta.x * 4.5),
                "dy": Double(delta.y * 5.5),
                "x": nx,
                "y": ny
            ])
        }
    }
}
