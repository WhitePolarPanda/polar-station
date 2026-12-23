#if POLAR_STATION
import AppKit
import MetalKit
import CoreVideo

/// Diagnostic events only. Match the temporary layer key in IOSurfaceLayer.
@MainActor
enum PolarStationRenderTrace {
    static let enabled = ProcessInfo.processInfo.environment["POLAR_STATION_RENDER_TRACE"] == "1"

    static func record(_ event: StaticString, window: @autoclosure () -> NSWindow? = nil,
                       view: NSView? = nil) {
        guard enabled else { return }
        let key = view?.layer.map { (UInt(bitPattern: Unmanaged.passUnretained($0).toOpaque()) >> 4) & 0xffffff }
        let number = window()?.windowNumber ?? view?.window?.windowNumber ?? -1
        NSLog("PS_RENDER %@ window=%ld layer=%@", String(describing: event), number,
              key.map { String($0, radix: 16) } ?? "-")
    }
}

/// AppKit presentation only. Godot owns the scene and all navigation semantics.
/// One engine context survives Pane retirement; each drawable shares its textures.
@MainActor
final class PolarStationGraphicsEngine: NSObject {
    static let shared = PolarStationGraphicsEngine()
    struct Failure: LocalizedError {
        let message: String
        var errorDescription: String? { message }
    }
    typealias Start = @convention(c) (Int32, UnsafeMutablePointer<UnsafeMutablePointer<CChar>?>?) -> Int32
    typealias Create = @convention(c) (UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> UInt64
    typealias HostEvent = @convention(c) (UnsafePointer<CChar>?, UnsafeMutableRawPointer?) -> Void
    typealias Subscribe = @convention(c) (UInt64, HostEvent?, UnsafeMutableRawPointer?) -> Void
    typealias Command = @convention(c) (UInt64, UnsafePointer<CChar>?, UnsafePointer<CChar>?) -> Void
    typealias Configure = @convention(c) (UInt64, Int32, Int32, Float, Int32) -> Void
    typealias ViewFlag = @convention(c) (UInt64) -> Int32
    typealias ViewAction = @convention(c) (UInt64) -> Void
    typealias Step = @convention(c) (UInt32) -> Int32
    typealias NativeHandle = @convention(c) () -> UInt64
    typealias NativeTexture = @convention(c) (UInt64) -> UInt64
    typealias Pointer = @convention(c) (Int32, Double, Double, Double, Double, Int32, Int32, UInt32, UInt32, Int32) -> Void
    typealias Magnify = @convention(c) (Double, Double, Double, UInt32) -> Void
    typealias Pan = @convention(c) (Double, Double, Double, Double, UInt32, UInt32) -> Void
    typealias Key = @convention(c) (UInt32, UInt32, Int32, UInt32) -> Void
    typealias Readbacks = @convention(c) () -> UInt64
    private(set) var device: MTLDevice!
    private(set) var queue: MTLCommandQueue!
    private(set) var pipeline: MTLRenderPipelineState!
    private var library: UnsafeMutableRawPointer?
    private var displayLink: CVDisplayLink?
    private var frameSource: DispatchSourceUserDataAdd?
    private var events: DispatchSourceRead?
    private var deadline: Timer?
    private var scheduled = false
    private let preparationGroup = DispatchGroup()
    private var preparingFrames = 0
    private let views = NSHashTable<PolarStationGraphicsView>.weakObjects()
    private var identities: Set<String> = []
    private var loadFailure: Error?
    private var started = false
    private(set) var subscribe: Subscribe!
    private(set) var command: Command!
    private(set) var configure: Configure!
    private(set) var needsFrame: ViewFlag!
    private(set) var select: ViewAction!
    private(set) var destroy: ViewAction!
    private(set) var texture: NativeTexture!
    private var dispatchEvents: (@convention(c) () -> Int64)!
    private(set) var pointer: Pointer!
    private(set) var magnify: Magnify!
    private(set) var pan: Pan!
    private(set) var key: Key!
    private var create: Create!
    private var step: Step!
    private var readbacks: Readbacks!
    private var stop: (@convention(c) () -> Void)!

    private func symbol<T>(_ name: String, _: T.Type) throws -> T {
        guard let address = dlsym(library, name) else { throw Failure(message: "Missing graphics entry: \(name)") }
        return unsafeBitCast(address, to: T.self)
    }
    private struct NativeResources: @unchecked Sendable {
        let library: UnsafeMutableRawPointer
        let device: MTLDevice
        let queue: MTLCommandQueue
        let pipeline: MTLRenderPipelineState
        let stop: @convention(c) () -> Void
    }
    // One writer publishes the result before leaving the group. Both consumers
    // run on the main actor, after notification or during application shutdown.
    private final class Bootstrap: @unchecked Sendable {
        let finished = DispatchGroup()
        var result: Result<NativeResources, Error>?
    }
    private var bootstrap: Bootstrap?
    private var shuttingDown = false

    private struct UnsupportedGPU: LocalizedError {
        var errorDescription: String? {
            "Idea Tree requires an Apple GPU. Open this workspace on a Mac with Apple silicon."
        }
    }

    nonisolated private static func loadNative(root: URL, executable: String) throws -> NativeResources {
        // Godot 4.7.2's Metal driver requires Apple4. Mac2 alone (including
        // the x86_64 test VM) can present terminals but cannot create this RD.
        guard MTLCreateSystemDefaultDevice()?.supportsFamily(.apple4) == true else {
            throw UnsupportedGPU()
        }
        guard let library = dlopen(root.appendingPathComponent("libgodot.dylib").path, RTLD_NOW | RTLD_LOCAL) else {
            throw Failure(message: "Idea Tree runtime unavailable: \(String(cString: dlerror()))")
        }
        func symbol<T>(_ name: String, _: T.Type) throws -> T {
            guard let ptr = dlsym(library, name) else { throw Failure(message: "Missing graphics entry: \(name)") }
            return unsafeBitCast(ptr, to: T.self)
        }
        let start = try symbol("polar_godot_start_owned", Start.self)
        let stop = try symbol("polar_godot_stop", (@convention(c) () -> Void).self)
        let args = [executable, "--path", root.appendingPathComponent("project").path,
                    "--display-driver", "native_rd", "--rendering-driver", "metal", "--rendering-method", "mobile",
                    "--render-thread", "safe", "--audio-driver", "Dummy", "--disable-vsync", "res://polar_graphics_host.tscn"]
        var argv = args.map { strdup($0) }
        defer { argv.forEach { free($0) } }
        guard start(Int32(argv.count), &argv) == 1 else { throw Failure(message: "Idea Tree engine startup failed") }
        var handedOff = false
        defer { if !handedOff { stop() } }
        let deviceHandle = try symbol("polar_godot_native_device", NativeHandle.self)()
        let queueHandle = try symbol("polar_godot_native_queue", NativeHandle.self)()
        guard let devicePointer = UnsafeRawPointer(bitPattern: UInt(deviceHandle)),
              let queuePointer = UnsafeRawPointer(bitPattern: UInt(queueHandle)) else {
            throw Failure(message: "Idea Tree Metal device unavailable")
        }
        let device = Unmanaged<AnyObject>.fromOpaque(devicePointer).takeUnretainedValue() as? MTLDevice
        let queue = Unmanaged<AnyObject>.fromOpaque(queuePointer).takeUnretainedValue() as? MTLCommandQueue
        guard let device, let queue else { throw Failure(message: "Invalid Idea Tree Metal device") }
        // Same-device, same-queue GPU presentation. No image conversion or CPU copy.
        let shader = """
            #include <metal_stdlib>
            using namespace metal;
            struct V { float4 p [[position]]; float2 uv; };
            vertex V vertex_main(uint i [[vertex_id]]) {
                float2 p[3] = {float2(-1,-1),float2(3,-1),float2(-1,3)};
                V o; o.p=float4(p[i],0,1); o.uv=float2(p[i].x*.5+.5,.5-p[i].y*.5); return o;
            }
            fragment float4 fragment_main(V v [[stage_in]], texture2d<float> image [[texture(0)]]) {
                constexpr sampler s(filter::nearest); return image.sample(s,v.uv);
            }
            """
        let shaders = try device.makeLibrary(source: shader, options: nil)
        let descriptor = MTLRenderPipelineDescriptor()
        descriptor.vertexFunction = shaders.makeFunction(name: "vertex_main")
        descriptor.fragmentFunction = shaders.makeFunction(name: "fragment_main")
        descriptor.colorAttachments[0].pixelFormat = .bgra8Unorm
        let pipeline = try device.makeRenderPipelineState(descriptor: descriptor)
        handedOff = true
        return NativeResources(library: library, device: device, queue: queue, pipeline: pipeline, stop: stop)
    }

    func prepare() {
        guard !started, bootstrap == nil, !shuttingDown, loadFailure == nil else { return }
        let work = Bootstrap()
        bootstrap = work
        work.finished.enter()
        let root = Bundle.main.resourceURL!.appendingPathComponent("graphics")
        let executable = Bundle.main.executablePath!
        DispatchQueue.global(qos: .utility).async {
            work.result = Result { try Self.loadNative(root: root, executable: executable) }
            work.finished.leave()
        }
        work.finished.notify(queue: .main) {
            guard self.bootstrap === work, let result = work.result else { return }
            self.bootstrap = nil
            self.finishPreparing(result)
        }
    }

    private func finishPreparing(_ result: Result<NativeResources, Error>) {
        do {
            let resources = try result.get()
            library = resources.library
            device = resources.device
            queue = resources.queue
            pipeline = resources.pipeline
            stop = resources.stop
            create = try symbol("polar_godot_view_create", Create.self)
            subscribe = try symbol("polar_godot_view_subscribe", Subscribe.self)
            command = try symbol("polar_godot_view_command", Command.self)
            configure = try symbol("polar_godot_view_configure", Configure.self)
            needsFrame = try symbol("polar_godot_view_needs_frame", ViewFlag.self)
            select = try symbol("polar_godot_view_input", ViewAction.self)
            destroy = try symbol("polar_godot_view_destroy", ViewAction.self)
            step = try symbol("polar_godot_step", Step.self)
            texture = try symbol("polar_godot_view_native_texture", NativeTexture.self)
            dispatchEvents = try symbol("polar_godot_dispatch_events", (@convention(c) () -> Int64).self)
            pointer = try symbol("polar_godot_pointer_event", Pointer.self)
            magnify = try symbol("polar_godot_magnify", Magnify.self)
            pan = try symbol("polar_godot_pan_event", Pan.self)
            key = try symbol("polar_godot_key", Key.self)
            readbacks = try symbol("polar_godot_readbacks", Readbacks.self)
            started = true
            let eventsFD = try symbol("polar_godot_events_fd", (@convention(c) () -> Int32).self)()
            if eventsFD >= 0 {
                let source = DispatchSource.makeReadSource(fileDescriptor: eventsFD, queue: .main)
                source.setEventHandler { [weak self] in MainActor.assumeIsolated { self?.dispatchReady() } }
                events = source; source.resume()
            }
            // CVDisplayLink supports the existing macOS 13 deployment target.
            // Its coalescing source crosses onto the engine's main-thread owner.
            let frames = DispatchSource.makeUserDataAddSource(queue: .main)
            frames.setEventHandler { [weak self] in
                MainActor.assumeIsolated {
                    PolarStationRenderTrace.record("graphics-display-link")
                    self?.tick()
                }
            }
            frameSource = frames; frames.resume()
            var link: CVDisplayLink?
            guard CVDisplayLinkCreateWithActiveCGDisplays(&link) == kCVReturnSuccess, let link else {
                throw Failure(message: "Cannot create Idea Tree display link")
            }
            CVDisplayLinkSetOutputHandler(link) { _, _, _, _, _ in
                frames.add(data: 1)
                return kCVReturnSuccess
            }
            displayLink = link
            NSLog("POLAR_GRAPHICS engine_started=1 renderer=metal method=mobile embedded=1")
            for view in views.allObjects {
                do { try view.mountEngine() } catch { view.showFailure(error) }
            }
        } catch {
            events?.cancel(); events = nil
            frameSource?.cancel(); frameSource = nil
            if let stop { stop() }
            started = false
            loadFailure = error
            for view in views.allObjects { view.showFailure(error) }
            if !(error is UnsupportedGPU) {
                NSLog("Idea Explorer startup failed: %@", String(describing: error))
            }
        }
    }
    func shutdown() {
        shuttingDown = true
        if let work = bootstrap {
            bootstrap = nil
            work.finished.wait() // Application termination only.
            if case .success(let resources) = work.result { resources.stop() }
        }
        guard started else { return }
        preparationGroup.wait()
        stopFrames(); displayLink = nil
        if preparingFrames > 0 { events?.resume() }
        events?.cancel(); events = nil; deadline?.invalidate(); deadline = nil
        frameSource?.cancel(); frameSource = nil
        for view in views.allObjects { view.retire() }
        // Teardown lifetime boundary only; normal frames never wait on the CPU.
        let last = queue.makeCommandBuffer(); last?.commit(); last?.waitUntilCompleted()
        NSLog("POLAR_GRAPHICS shutdown readbacks=%llu", readbacks())
        stop(); started = false
        // Do not dlclose: the engine cannot reinitialize in this process.
    }
    func register(_ view: PolarStationGraphicsView) throws {
        if let loadFailure, !(loadFailure is UnsupportedGPU) { throw loadFailure }
        guard !shuttingDown, identities.insert(view.identity).inserted else {
            throw Failure(message: "Idea Tree identity unavailable")
        }
        views.add(view)
        if let loadFailure {
            view.showFailure(loadFailure)
        } else if started {
            do { try view.mountEngine() } catch { detach(view); throw error }
        } else {
            prepare()
        }
    }
    func createView(_ identity: String) throws -> UInt64 {
        let id = identity.withCString { name in "res://itree_workspace.tscn".withCString { create(name, $0) } }
        guard id != 0 else { throw Failure(message: "Cannot load the Idea Tree scene") }
        return id
    }
    func finishPreparation(_ view: PolarStationGraphicsView) {
        guard started, !view.preparingFrame, view.viewHandle != 0 else { return }
        let handle = view.viewHandle
        subscribe(handle, nil, nil)
        view.preparingFrame = true
        if preparingFrames == 0 { events?.suspend() }
        preparingFrames += 1
        let apply: Command = command
        let singleViewStep: Step? = views.allObjects.count == 1 ? step : nil
        let group = preparationGroup
        group.enter()
        DispatchQueue.global(qos: .userInitiated).async {
            apply(handle, "finish_result_preparation", singleViewStep == nil ? "" : "host_step")
            if let singleViewStep { _ = singleViewStep(0) }
            group.leave()
            DispatchQueue.main.async {
                self.preparingFrames -= 1
                view.preparingFrame = false
                if self.preparingFrames == 0 { self.events?.resume() }
                guard self.started else { return }
                if view.viewHandle == 0 {
                    self.destroy(handle)
                } else {
                    if singleViewStep != nil { view.retainPreparedTexture() }
                    view.prepareSize = nil
                    view.subscribeHostEvents()
                    self.wake()
                }
                if self.preparingFrames == 0 { self.dispatchReady() }
            }
        }
    }
    func detach(_ view: PolarStationGraphicsView) {
        if view.viewHandle != 0 && !view.preparingFrame { destroy(view.viewHandle) }
        identities.remove(view.identity); views.remove(view)
        if !views.allObjects.contains(where: { $0.wasVisible }) { stopFrames() }
        if started && preparingFrames == 0 { NSLog("POLAR_GRAPHICS retired views=%lu readbacks=%llu", identities.count, readbacks()) }
    }
    func input(_ view: PolarStationGraphicsView, _ send: () -> Void) {
        guard view.viewHandle != 0 else { return }
        select(view.viewHandle); send(); wake()
    }
    func wake() {
        guard started, !scheduled else { return }
        scheduled = true
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.scheduled = false; self.tick()
        }
    }
    private func dispatchReady() {
        guard started, preparingFrames == 0 else { return }
        deadline?.invalidate(); deadline = nil
        let delay = dispatchEvents()
        wake()
        if delay >= 0 {
            let timer = Timer(timeInterval: Double(max(1, delay)) / 1000, repeats: false) { [weak self] _ in
                MainActor.assumeIsolated { self?.dispatchReady() }
            }
            RunLoop.main.add(timer, forMode: .common); deadline = timer
        }
    }
    private func stopFrames() {
        if let displayLink, CVDisplayLinkIsRunning(displayLink) { CVDisplayLinkStop(displayLink) }
    }
    private func tick() {
        guard started, preparingFrames == 0 else { return }
        var visible: [PolarStationGraphicsView] = []
        let states = views.allObjects.filter { $0.viewHandle != 0 && $0.prepareSize == nil }.map { view in
            (view: view, shown: view.window?.occlusionState.contains(.visible) == true && view.layoutVisible && !view.isHiddenOrHasHiddenAncestor && view.bounds.width > 1 && view.bounds.height > 1)
        }
        // Retire the old Tab before activating its replacement, independently
        // of NSHashTable enumeration order. Window-scoped scenes can then move.
        for activating in [false, true] {
            for state in states where state.shown == activating {
                let view = state.view
                let previous = view.wasVisible
                view.wasVisible = state.shown
                if !state.shown && previous { view.releaseInput(); view.releaseDrawables() }
                let pixels = view.convertToBacking(view.bounds).size
                configure(view.viewHandle, Int32(max(1, pixels.width)), Int32(max(1, pixels.height)), Float(view.window?.backingScaleFactor ?? 1), state.shown ? 1 : 0)
                if state.shown { visible.append(view) }
            }
        }
        let pending = visible.filter { needsFrame($0.viewHandle) != 0 }
        guard !pending.isEmpty else { stopFrames(); return }
        PolarStationRenderTrace.record("godot-step")
        guard step(0) == 0 else { stopFrames(); NSLog("POLAR_GRAPHICS engine stopped"); return }
        for view in pending { view.draw() }
        if visible.contains(where: { needsFrame($0.viewHandle) != 0 }) {
            if let displayLink, !CVDisplayLinkIsRunning(displayLink) { CVDisplayLinkStart(displayLink) }
        } else { stopFrames() }
    }

}

@MainActor
final class PolarStationGraphicsView: MTKView, MTKViewDelegate {
    let identity: String
    private(set) var viewHandle: UInt64 = 0
    private var hostEventGeneration: UInt64 = 0
    var hostEvent: (([String: Any]) -> Void)? {
        didSet {
            hostEventGeneration &+= 1
            subscribeHostEvents()
        }
    }
    fileprivate var preparingFrame = false
    private var preparedTexture: MTLTexture?
    private var preparedResultConfirmed = false
    fileprivate func retainPreparedTexture() {
        guard let pointer = UnsafeRawPointer(bitPattern: UInt(engine.texture(viewHandle))) else { return }
        preparedTexture = Unmanaged<AnyObject>.fromOpaque(pointer).takeUnretainedValue() as? MTLTexture
    }
    func confirmPreparedResult() {
        preparedResultConfirmed = true
        presentPreparedFrameIfVisible()
    }
    private func presentPreparedFrameIfVisible() {
        guard preparedResultConfirmed, preparedTexture != nil, layoutVisible,
              window?.occlusionState.contains(.visible) == true, !isHiddenOrHasHiddenAncestor else { return }
        draw()
    }
    var prepareSize: (CGSize, CGFloat)?
    func finishResultPreparation() { engine.finishPreparation(self) }
    fileprivate func subscribeHostEvents() {
        guard viewHandle != 0, !preparingFrame else { return }
        engine.subscribe(viewHandle, hostEvent == nil ? nil : Self.receiveHostEvent,
                         hostEvent == nil ? nil : Unmanaged.passUnretained(self).toOpaque())
    }
    private static let receiveHostEvent: PolarStationGraphicsEngine.HostEvent = { bytes, context in
        guard let bytes, let context,
              let data = String(cString: bytes).data(using: .utf8),
              let event = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
        MainActor.assumeIsolated {
            let view = Unmanaged<PolarStationGraphicsView>.fromOpaque(context).takeUnretainedValue()
            let generation = view.hostEventGeneration
            DispatchQueue.main.async { [weak view] in
                guard let view, view.viewHandle != 0, view.hostEventGeneration == generation else { return }
                view.hostEvent?(event)
            }
        }
    }
    private var retired = false
    private var mountFailed = false
    private var pendingCommands: [(String, String)] = []
    private var scope: String?
    private var filePanel: NSSavePanel?
    func sendCommand(_ action: String, query: String) {
        guard !retired, !mountFailed else { return }
        guard viewHandle != 0 else {
            if action == "open_result_page" || action == "open_columbus" {
                pendingCommands.removeAll { $0.0 == "open_result_page" || $0.0 == "open_columbus" }
            }
            pendingCommands.append((action, query))
            return
        }
        if ["prepare_result_page", "open_result_page", "open_columbus"].contains(action) {
            preparedTexture = nil
            preparedResultConfirmed = false
        }
        if action == "prepare_result_page", let (size, scale) = prepareSize {
            engine.configure(viewHandle, Int32(max(1, size.width * scale)), Int32(max(1, size.height * scale)), Float(scale), 1)
            engine.command(viewHandle, action, query)
            return
        }
        if action == "open_files" || action == "install_view_package" || action == "open_browsing_configuration" {
            guard filePanel == nil, viewHandle != 0, let window else { return }
            let panel = NSOpenPanel()
            panel.title = action == "open_files" ? "Open Idea Trees" : action == "open_browsing_configuration" ? "Open Browsing Configuration" : "Install trusted view package"; panel.canChooseDirectories = false
            panel.canChooseFiles = true; panel.allowsMultipleSelection = action == "open_files"
            let origin = viewHandle
            filePanel = panel
            panel.beginSheetModal(for: window) { [weak self] result in
                guard let self else { return }
                self.filePanel = nil
                guard result == .OK, self.viewHandle == origin, origin != 0,
                      let bytes = try? JSONSerialization.data(withJSONObject: panel.urls.map(\.path)),
                      let paths = String(data: bytes, encoding: .utf8) else { return }
                self.sendCommand(action == "open_files" ? "load_files" : action == "open_browsing_configuration" ? "load_browsing_configuration" : "install_package", query: action == "open_files" ? paths : (panel.url?.path ?? ""))
            }
            return
        }
        if action == "export_view_package" {
            guard filePanel == nil, viewHandle != 0, let window else { return }
            let panel = NSSavePanel()
            panel.title = "Export view package"; panel.nameFieldStringValue = query.replacingOccurrences(of: "/", with: "-") + ".polar-view.zip"
            let origin = viewHandle; filePanel = panel
            panel.beginSheetModal(for: window) { [weak self] result in
                guard let self else { return }
                self.filePanel = nil
                guard result == .OK, self.viewHandle == origin, origin != 0, let url = panel.url,
                      let bytes = try? JSONSerialization.data(withJSONObject: ["id":query,"destination":url.path]),
                      let request = String(data:bytes,encoding:.utf8) else { return }
                self.sendCommand("export_package",query:request)
            }
            return
        }
        if action == "open_files" || action == "read" { window?.makeFirstResponder(self) }
        engine.input(self) {
            action.withCString { name in query.withCString { engine.command(viewHandle, name, $0) } }
        }
    }
    var focusOwner: (() -> Void)?
    var blurOwner: (() -> Void)?
    var wasVisible = false
    private(set) var layoutVisible = false
    func setPresentation(scope: String, visible: Bool) {
        self.scope = scope
        layoutVisible = visible
        if visible { presentPreparedFrameIfVisible() }
        if viewHandle != 0 && !preparingFrame { engine.command(viewHandle, "bind_window", scope) }
        engine.wake()
    }
    private var windowObservers: [NSObjectProtocol] = []
    private var heldButtons: UInt32 = 0
    private var heldKeys: [UInt16: (UInt32, UInt32)] = [:]
    private var tracking: NSTrackingArea?
    private var pointerPosition = NSPoint.zero
    private let engine = PolarStationGraphicsEngine.shared
    override var acceptsFirstResponder: Bool { true }

    init?(viewID: String) throws {
        identity = viewID
        super.init(frame: .zero, device: nil)
        isPaused = true; enableSetNeedsDisplay = true; framebufferOnly = true
        colorPixelFormat = .bgra8Unorm; delegate = self
        setAccessibilityLabel("Idea Tree")
        try engine.register(self)
    }
    fileprivate func mountEngine() throws {
        guard !retired, viewHandle == 0 else { return }
        device = engine.device
        viewHandle = try engine.createView(identity)
        subscribeHostEvents()
        if let scope { engine.command(viewHandle, "bind_window", scope) }
        let commands = pendingCommands
        pendingCommands.removeAll()
        for (action, query) in commands { sendCommand(action, query: query) }
        engine.wake()
    }
    fileprivate func showFailure(_ error: Error) {
        guard !retired else { return }
        mountFailed = true
        pendingCommands.removeAll()
        let label = NSTextField(wrappingLabelWithString: error.localizedDescription)
        label.frame = bounds
        label.autoresizingMask = [.width, .height]
        addSubview(label)
    }
    required init(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) { engine.wake() }
    func draw(in view: MTKView) {
        guard viewHandle != 0 else { return }
        if let image = preparedTexture, preparedResultConfirmed && layoutVisible {
            if Int(drawableSize.width.rounded()) == image.width && Int(drawableSize.height.rounded()) == image.height {
                if present(image) { preparedTexture = nil }
                return
            }
            preparedTexture = nil
        }
        guard wasVisible, let pointer = UnsafeRawPointer(bitPattern: UInt(engine.texture(viewHandle))),
              let image = Unmanaged<AnyObject>.fromOpaque(pointer).takeUnretainedValue() as? MTLTexture else { return }
        _ = present(image)
    }
    private func present(_ image: MTLTexture) -> Bool {
        guard let pass = currentRenderPassDescriptor, let drawable = currentDrawable,
              let command = engine.queue.makeCommandBuffer(),
              let encoder = command.makeRenderCommandEncoder(descriptor: pass) else { return false }
        command.label = "Idea Explorer Pane presentation"
        encoder.setRenderPipelineState(engine.pipeline); encoder.setFragmentTexture(image, index: 0)
        encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3); encoder.endEncoding()
        command.present(drawable); command.commit()
        PolarStationRenderTrace.record("graphics-present", view: self)
        return true
    }
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        for observer in windowObservers { NotificationCenter.default.removeObserver(observer) }
        windowObservers.removeAll()
        if let window {
            for name in [NSWindow.didChangeOcclusionStateNotification, NSWindow.didMiniaturizeNotification,
                         NSWindow.didDeminiaturizeNotification, NSWindow.didChangeBackingPropertiesNotification,
                         NSWindow.didBecomeKeyNotification, NSWindow.didResignKeyNotification] {
                windowObservers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                    MainActor.assumeIsolated { self?.engine.wake() }
                })
            }
        }
        engine.wake()
    }
    override func viewDidHide() { super.viewDidHide(); engine.wake() }
    override func viewDidUnhide() { super.viewDidUnhide(); engine.wake() }
    override func layout() { super.layout(); engine.wake() }
    func retire() {
        filePanel?.cancel(nil); filePanel = nil
        guard !retired else { return }
        retired = true; pendingCommands.removeAll(); preparedTexture = nil
        hostEvent = nil
        if !preparingFrame { releaseInput() }; engine.detach(self); viewHandle = 0
        releaseDrawables()
        for observer in windowObservers { NotificationCenter.default.removeObserver(observer) }
        windowObservers.removeAll()
    }
    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        tracking = NSTrackingArea(rect: bounds, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect], owner: self)
        addTrackingArea(tracking!)
        super.updateTrackingAreas()
    }
    private func modifiers(_ event: NSEvent) -> UInt32 {
        (event.modifierFlags.contains(.shift) ? 1 : 0) |
        (event.modifierFlags.contains(.control) || event.modifierFlags.contains(.command) ? 4 : 0) |
        (event.modifierFlags.contains(.option) ? 8 : 0)
    }
    private func mouse(_ event: NSEvent, button: Int32 = 0, pressed: Int32 = 0) {
        let local = convert(event.locationInWindow, from: nil)
        let point = NSPoint(x: local.x, y: bounds.height - local.y)
        if button > 0 {
            let bit = UInt32(1) << UInt32(button - 1)
            if pressed != 0 { heldButtons |= bit } else { heldButtons &= ~bit }
        }
        // NSEvent raises for clickCount on motion, scroll and gesture events.
        let doubleClick = button != 0 && pressed != 0 && event.clickCount == 2
        engine.input(self) { engine.pointer(button == 0 ? 0 : 1, point.x, point.y, point.x-pointerPosition.x, point.y-pointerPosition.y, button, pressed, heldButtons, modifiers(event), doubleClick ? 1 : 0) }
        pointerPosition = point
    }
    override func mouseDown(with event: NSEvent) {
        let before = window?.firstResponder
        let accepted = window?.makeFirstResponder(self) ?? false
        if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil {
            NSLog("Station graphics click view=%@ key=%d before=%@ accepted=%d after=%@", identity, window?.isKeyWindow == true ? 1 : 0, String(describing: before), accepted ? 1 : 0, String(describing: window?.firstResponder))
        }
        mouse(event, button: 1, pressed: 1)
    }
    override func mouseUp(with event: NSEvent) { mouse(event, button: 1) }
    override func rightMouseDown(with event: NSEvent) { window?.makeFirstResponder(self); mouse(event, button: 2, pressed: 1) }
    override func rightMouseUp(with event: NSEvent) { mouse(event, button: 2) }
    override func otherMouseDown(with event: NSEvent) { mouse(event, button: 3, pressed: 1) }
    override func otherMouseUp(with event: NSEvent) { mouse(event, button: 3) }
    override func mouseMoved(with event: NSEvent) { mouse(event) }
    override func mouseDragged(with event: NSEvent) { mouse(event) }
    override func rightMouseDragged(with event: NSEvent) { mouse(event) }
    override func otherMouseDragged(with event: NSEvent) { mouse(event) }
    override func magnify(with event: NSEvent) {
        mouse(event)
        if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil {
            NSLog("POLAR_GRAPHICS magnify view=%@ point=%@ factor=%g", identity, NSStringFromPoint(pointerPosition), 1 + event.magnification)
        }
        engine.input(self) { engine.magnify(pointerPosition.x, pointerPosition.y, 1 + event.magnification, modifiers(event)) }
    }
    override func scrollWheel(with event: NSEvent) {
        if event.hasPreciseScrollingDeltas {
            mouse(event)
            if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil {
                NSLog("POLAR_GRAPHICS pan view=%@ point=%@ delta=%g,%g", identity, NSStringFromPoint(pointerPosition), event.scrollingDeltaX, event.scrollingDeltaY)
            }
            // Spatial gestures use ten logical pixels per unit. Preserve the
            // precise-scroll point displacement. Like Godot macOS processPanEvent,
            // convert AppKit scroll direction to PanGesture direction once.
            var phase: UInt32 = 0
            if event.phase.contains(.began) { phase |= 1 }
            if !event.phase.intersection([.ended,.cancelled]).isEmpty || !event.momentumPhase.intersection([.ended,.cancelled]).isEmpty { phase |= 2 }
            if !event.momentumPhase.isEmpty { phase |= 4 }
            engine.input(self) { engine.pan(pointerPosition.x, pointerPosition.y, -event.scrollingDeltaX * 0.1, -event.scrollingDeltaY * 0.1, modifiers(event), phase) }
            return
        }
        guard event.scrollingDeltaY != 0 else { return }
        mouse(event)
        let button: Int32 = event.scrollingDeltaY > 0 ? 4 : 5
        engine.input(self) {
            engine.pointer(1, pointerPosition.x, pointerPosition.y, 0, 0, button, 1, heldButtons, modifiers(event), 0)
            engine.pointer(1, pointerPosition.x, pointerPosition.y, 0, 0, button, 0, heldButtons, modifiers(event), 0)
        }
    }
    private func keyValues(_ event: NSEvent) -> (UInt32, UInt32) {
        let special: [UInt16: UInt32] = [36: 0xff0d, 53: 0xff1b, 51: 0xff08, 48: 0xff09, 123: 0xff51, 126: 0xff52, 124: 0xff53, 125: 0xff54, 117: 0xffff]
        return (event.characters?.unicodeScalars.first?.value ?? 0, special[event.keyCode] ?? event.charactersIgnoringModifiers?.unicodeScalars.first?.value ?? 0)
    }
    override func keyDown(with event: NSEvent) {
        let values = keyValues(event); heldKeys[event.keyCode] = values
        engine.input(self) { engine.key(values.0, values.1, 1, modifiers(event)) }
    }
    override func keyUp(with event: NSEvent) {
        let values = heldKeys.removeValue(forKey: event.keyCode) ?? keyValues(event)
        engine.input(self) { engine.key(values.0, values.1, 0, modifiers(event)) }
    }
    override func becomeFirstResponder() -> Bool {
        let accepted = super.becomeFirstResponder()
        if ProcessInfo.processInfo.environment["POLAR_STATION_TRACE_DIR"] != nil { NSLog("Station graphics focus view=%@ accepted=%d key=%d",identity,accepted ? 1 : 0,window?.isKeyWindow == true ? 1 : 0) }
        if accepted { focusOwner?() }
        return accepted
    }
    override func resignFirstResponder() -> Bool { releaseInput(); blurOwner?(); return super.resignFirstResponder() }
    func releaseInput() {
        engine.input(self) {
            for button in 1...3 where heldButtons & (1 << (button-1)) != 0 {
                heldButtons &= ~(1 << (button-1))
                engine.pointer(1, pointerPosition.x, pointerPosition.y, 0, 0, Int32(button), 0, heldButtons, 0, 0)
            }
            for (_, values) in heldKeys { engine.key(values.0, values.1, 0, 0) }
            heldKeys.removeAll()
        }
    }
}
#endif
