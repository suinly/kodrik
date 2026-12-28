import AppKit

// CuaDriver owns input. This window only draws feedback and never becomes key.
@MainActor
final class AgentPointer: NSPanel {
    private let ring = CAShapeLayer()
    private var hide: Task<Void, Never>?

    init() {
        super.init(contentRect: CGRect(x: 0, y: 0, width: 76, height: 76),
                   styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        backgroundColor = .clear
        isOpaque = false
        hasShadow = false
        ignoresMouseEvents = true
        hidesOnDeactivate = false
        level = .screenSaver
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary]
        let view = NSView(frame: CGRect(origin: .zero, size: frame.size))
        view.wantsLayer = true
        ring.frame = view.bounds
        ring.path = CGPath(ellipseIn: view.bounds.insetBy(dx: 16, dy: 16), transform: nil)
        ring.strokeColor = NSColor.systemMint.cgColor
        ring.fillColor = NSColor.systemMint.withAlphaComponent(0.13).cgColor
        ring.lineWidth = 2
        ring.shadowOpacity = 0.6
        ring.shadowOffset = .zero
        view.layer?.addSublayer(ring)
        let arrow = CAShapeLayer()
        let path = CGMutablePath()
        path.addLines(between: [CGPoint(x: 38,y: 38), CGPoint(x: 43,y: 13), CGPoint(x: 49,y: 24), CGPoint(x: 61,y: 27)])
        path.closeSubpath()
        arrow.path = path
        arrow.fillColor = NSColor.systemMint.cgColor
        arrow.strokeColor = NSColor.black.cgColor
        arrow.lineWidth = 1.6
        arrow.lineJoin = .round
        view.layer?.addSublayer(arrow)
        contentView = view
    }

    func indicate(_ point: CGPoint, guide: Bool) {
        hide?.cancel()
        let origin = CGPoint(x: point.x - 38, y: CGDisplayBounds(CGMainDisplayID()).height - point.y - 38)
        let motion = !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        if isVisible && motion {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0.16
                context.timingFunction = CAMediaTimingFunction(name: .easeInEaseOut)
                animator().setFrameOrigin(origin)
            }
        } else {
            setFrameOrigin(origin)
            orderFrontRegardless()
        }
        if motion {
            let pulse = CABasicAnimation(keyPath: "transform.scale")
            pulse.fromValue = 0.45
            pulse.toValue = 1
            pulse.duration = 0.32
            pulse.timingFunction = CAMediaTimingFunction(name: .easeOut)
            ring.add(pulse, forKey: "pulse")
        }
        hide = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(guide ? 3000 : 950))
            if !Task.isCancelled { self?.orderOut(nil) }
        }
    }

    func clear() {
        hide?.cancel()
        orderOut(nil)
    }
}

// Read only physical activity counters. No key codes, text or synthetic input.
struct Activity: Equatable {
    let keys = CGEventSource.counterForEventType(.hidSystemState, eventType: .keyDown)
    let clicks = CGEventSource.counterForEventType(.hidSystemState, eventType: .leftMouseDown)
    let right = CGEventSource.counterForEventType(.hidSystemState, eventType: .rightMouseDown)
    let scroll = CGEventSource.counterForEventType(.hidSystemState, eventType: .scrollWheel)

    func intervened(since prior: Activity, inWindow: Bool) -> Bool {
        keys != prior.keys || (inWindow && (clicks != prior.clicks || right != prior.right || scroll != prior.scroll))
    }
}
