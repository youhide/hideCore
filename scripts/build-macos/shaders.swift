// Has every graphics card of this Mac compile each pair of shaders in a library.
import Metal

let library = URL(fileURLWithPath: CommandLine.arguments[1])
var failed = false
for card in MTLCopyAllDevices() {
    let shaders = try card.makeLibrary(URL: library)
    let pairs = shaders.functionNames.filter { $0.hasSuffix("_vertex") }.map { $0.dropLast(7) }
    if pairs.isEmpty { fatalError("no shaders in \(library.path)") }
    for pair in pairs.sorted() {
        let drawing = MTLRenderPipelineDescriptor()
        drawing.vertexFunction = shaders.makeFunction(name: "\(pair)_vertex")
        drawing.fragmentFunction = shaders.makeFunction(name: "\(pair)_fragment")
        drawing.colorAttachments[0].pixelFormat = .bgra8Unorm
        drawing.colorAttachments[0].isBlendingEnabled = true
        do {
            _ = try card.makeRenderPipelineState(descriptor: drawing)
        } catch {
            print("\(card.name) cannot compile \(pair): \(error.localizedDescription)")
            failed = true
        }
    }
    print("\(card.name): \(pairs.count) pairs of shaders")
}
exit(failed ? 1 : 0)
