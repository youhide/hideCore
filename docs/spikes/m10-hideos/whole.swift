// A trial for ADR 0042: a whole computer started by its own boot loader, in a window.
// whole DISK FOLDER [--headless SECONDS] [--size WxH] [--installer ISO]
import AppKit
import Virtualization

setvbuf(stdout, nil, _IOLBF, 0)
var args = Array(CommandLine.arguments.dropFirst())
func option(_ name: String) -> String? {
    guard let i = args.firstIndex(of: name), i + 1 < args.count else { return nil }
    let value = args[i + 1]
    args.removeSubrange(i...(i + 1))
    return value
}
let headless = option("--headless").flatMap(Double.init)
let size = (option("--size") ?? "1440x900").split(separator: "x").compactMap { Int($0) }
let iso = option("--installer")
let fixed = option("--fixed") != nil
guard args.count == 2, size.count == 2 else {
    print("whole DISK FOLDER [--headless SECONDS] [--size WxH] [--installer ISO]")
    exit(2)
}
let folder = URL(fileURLWithPath: args[1])
let begun = Date()
func say(_ text: String) { print(String(format: "%7.2f  %@", Date().timeIntervalSince(begun), text)) }

func configuration() throws -> VZVirtualMachineConfiguration {
    let c = VZVirtualMachineConfiguration()
    c.cpuCount = min(4, VZVirtualMachineConfiguration.maximumAllowedCPUCount)
    c.memorySize = 4 << 30
    let platform = VZGenericPlatformConfiguration()
    let id = folder.appendingPathComponent("machine-id")
    if let data = try? Data(contentsOf: id), let known = VZGenericMachineIdentifier(dataRepresentation: data) {
        platform.machineIdentifier = known
    } else {
        try platform.machineIdentifier.dataRepresentation.write(to: id)
    }
    c.platform = platform
    let loader = VZEFIBootLoader()
    let store = folder.appendingPathComponent("efi-variables")
    loader.variableStore = FileManager.default.fileExists(atPath: store.path)
        ? VZEFIVariableStore(url: store) : try VZEFIVariableStore(creatingVariableStoreAt: store)
    c.bootLoader = loader
    var disks: [VZStorageDeviceConfiguration] = [
        VZVirtioBlockDeviceConfiguration(attachment: try VZDiskImageStorageDeviceAttachment(
            url: URL(fileURLWithPath: args[0]), readOnly: false, cachingMode: .automatic, synchronizationMode: .fsync))
    ]
    if let iso {
        disks.append(VZUSBMassStorageDeviceConfiguration(
            attachment: try VZDiskImageStorageDeviceAttachment(url: URL(fileURLWithPath: iso), readOnly: true)))
    }
    c.storageDevices = disks
    let net = VZVirtioNetworkDeviceConfiguration()
    net.attachment = VZNATNetworkDeviceAttachment()
    c.networkDevices = [net]
    let graphics = VZVirtioGraphicsDeviceConfiguration()
    graphics.scanouts = [VZVirtioGraphicsScanoutConfiguration(widthInPixels: size[0], heightInPixels: size[1])]
    c.graphicsDevices = [graphics]
    c.keyboards = [VZUSBKeyboardConfiguration()]
    c.pointingDevices = [VZUSBScreenCoordinatePointingDeviceConfiguration()]
    let sound = VZVirtioSoundDeviceConfiguration()
    let out = VZVirtioSoundDeviceOutputStreamConfiguration()
    out.sink = VZHostAudioOutputStreamSink()
    sound.streams = [out]
    c.audioDevices = [sound]
    c.entropyDevices = [VZVirtioEntropyDeviceConfiguration()]
    c.memoryBalloonDevices = [VZVirtioTraditionalMemoryBalloonDeviceConfiguration()]
    let console = VZVirtioConsoleDeviceSerialPortConfiguration()
    let log = folder.appendingPathComponent("console.log")
    // What is written to the pipe `in` is typed on the console.
    let pipe = folder.appendingPathComponent("in").path
    unlink(pipe); mkfifo(pipe, 0o600)
    FileManager.default.createFile(atPath: log.path, contents: nil)
    console.attachment = VZFileHandleSerialPortAttachment(
        fileHandleForReading: FileHandle(fileDescriptor: open(pipe, O_RDWR)), fileHandleForWriting: try FileHandle(forWritingTo: log))
    c.serialPorts = [console]
    let channels = VZVirtioConsoleDeviceConfiguration()
    let spice = VZVirtioConsolePortConfiguration()
    spice.name = VZSpiceAgentPortAttachment.spiceAgentPortName
    spice.attachment = VZSpiceAgentPortAttachment()
    channels.ports[0] = spice
    c.consoleDevices = [channels]
    try c.validate()
    return c
}

final class Trial: NSObject, NSApplicationDelegate, NSWindowDelegate, VZVirtualMachineDelegate {
    let vm: VZVirtualMachine
    var window: NSWindow?
    init(_ vm: VZVirtualMachine) { self.vm = vm }

    func applicationDidFinishLaunching(_: Notification) {
        vm.delegate = self
        if headless == nil {
            let view = VZVirtualMachineView()
            view.virtualMachine = vm
            view.capturesSystemKeys = false
            view.automaticallyReconfiguresDisplay = !fixed
            let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: size[0], height: size[1]),
                styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
            window.title = "hideOS (trial)"
            window.contentView = view
            window.center()
            window.delegate = self
            window.makeKeyAndOrderFront(nil)
            NSApp.activate(ignoringOtherApps: true)
            self.window = window
            types(into: view)
        }
        vm.start { result in
            switch result {
            case .success: say("started")
            case .failure(let error): say("did not start: \(error)"); exit(1)
            }
        }
        if let headless { DispatchQueue.main.asyncAfter(deadline: .now() + headless) { self.end() } }
    }
    // Each line of the pipe `keys` is typed in the window: words, or <return>, <tab>, <super>, <escape>.
    func types(into view: NSView) {
        let pipe = folder.appendingPathComponent("keys").path
        unlink(pipe); mkfifo(pipe, 0o600)
        let codes: [Character: UInt16] = ["a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11,
            "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17, "o": 31, "u": 32, "i": 34, "p": 35, "l": 37, "j": 38, "k": 40,
            "n": 45, "m": 46, " ": 49, "-": 27, ".": 47, "/": 44]
        let named: [String: UInt16] = ["<return>": 36, "<tab>": 48, "<escape>": 53, "<down>": 125, "<up>": 126]
        func press(_ code: UInt16, _ text: String) {
            DispatchQueue.main.sync {
                for type in [NSEvent.EventType.keyDown, .keyUp] {
                    let event = NSEvent.keyEvent(with: type, location: .zero, modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                        windowNumber: view.window!.windowNumber, context: nil, characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)!
                    type == .keyDown ? view.keyDown(with: event) : view.keyUp(with: event)
                }
            }
            usleep(60_000)
        }
        func command(_ down: Bool) {
            DispatchQueue.main.sync {
                view.flagsChanged(with: NSEvent.keyEvent(with: .flagsChanged, location: .zero, modifierFlags: down ? [.command, NSEvent.ModifierFlags(rawValue: 8)] : [],
                    timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: view.window!.windowNumber, context: nil, characters: "",
                    charactersIgnoringModifiers: "", isARepeat: false, keyCode: 55)!)
            }
            usleep(80_000)
        }
        Thread.detachNewThread {
            let file = fdopen(open(pipe, O_RDWR), "r")
            while let line = self.readLine(from: file) {
                if line == "<super>" { command(true); command(false) }
                else if line.hasPrefix("<super>"), let code = codes[line.last!] { command(true); press(code, String(line.last!)); command(false) }
                else if let code = named[line] { press(code, "") }
                else if line == "<button>" { DispatchQueue.main.sync { do { try self.vm.requestStop(); say("button") } catch { say("button: \(error)") } } }
                else if line == "<slow>" { for i in 0..<40 { press(i % 2 == 0 ? 0 : 51, i % 2 == 0 ? "a" : "\u{7f}"); usleep(200_000) } }
                else if line.hasPrefix("<drag>") {
                    // <drag> X Y [free]: from that point of hideOS's screen, in circles for six seconds; `free` holds no button.
                    let at = line.split(separator: " ").compactMap { Double($0) }, holds = !line.hasSuffix("free")
                    func mouse(_ type: NSEvent.EventType, _ x: Double, _ y: Double) {
                        DispatchQueue.main.sync {
                            let place = NSPoint(x: x * view.bounds.width / Double(size[0]), y: view.bounds.height - y * view.bounds.height / Double(size[1]))
                            let event = NSEvent.mouseEvent(with: type, location: view.convert(place, to: nil), modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                                windowNumber: view.window!.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
                            switch type {
                            case .leftMouseDown: view.mouseDown(with: event)
                            case .leftMouseUp: view.mouseUp(with: event)
                            case .leftMouseDragged: view.mouseDragged(with: event)
                            default: view.mouseMoved(with: event)
                            }
                        }
                    }
                    mouse(.mouseMoved, at[0], at[1]); usleep(300_000)
                    if holds { mouse(.leftMouseDown, at[0], at[1]); usleep(100_000) }
                    let from = Date()
                    while case let p = Date().timeIntervalSince(from), p < 6 {
                        mouse(holds ? .leftMouseDragged : .mouseMoved, at[0] + 180 * sin(p / 0.7), at[1] + 60 * (1 - cos(p / 0.7))); usleep(8_000)
                    }
                    if holds { mouse(.leftMouseUp, at[0], at[1]) }
                }
                else { for one in line { if let code = codes[one] { press(code, String(one)) } } }
                say("typed")
            }
        }
    }
    func readLine(from file: UnsafeMutablePointer<FILE>?) -> String? {
        var buffer = [CChar](repeating: 0, count: 1000)
        guard fgets(&buffer, 1000, file) != nil else { return nil }
        return String(cString: buffer).trimmingCharacters(in: .newlines)
    }
    func windowWillClose(_: Notification) { end() }
    func end() {
        say("asked to shut down")
        try? vm.requestStop()
        DispatchQueue.main.asyncAfter(deadline: .now() + 20) {
            self.vm.stop { _ in say("stopped by force"); exit(0) }
        }
    }
    func guestDidStop(_: VZVirtualMachine) { say("it shut down"); exit(0) }
    func virtualMachine(_: VZVirtualMachine, didStopWithError error: Error) { say("ended: \(error)"); exit(1) }
}

do {
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    let app = NSApplication.shared
    app.setActivationPolicy(headless == nil ? .regular : .prohibited)
    let trial = Trial(VZVirtualMachine(configuration: try configuration()))
    app.delegate = trial
    app.run()
} catch {
    say("no: \(error)")
    exit(1)
}
