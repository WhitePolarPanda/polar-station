import Foundation

/// macOS login(1) can report zero even when the interactive command failed.
/// Only the command's numeric status crosses this boundary. The PTY retains
/// stdin, stdout and stderr for prompts, passwords and command output.
public final class ToolSetupCommandResult {
    private let directory: URL
    private var statusFile: URL { directory.appendingPathComponent("status") }

    public init() throws {
        directory = FileManager.default.temporaryDirectory
            .appendingPathComponent("station-setup-" + UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: false,
                                               attributes: [.posixPermissions: 0o700])
    }

    deinit { try? FileManager.default.removeItem(at: directory) }

    public func terminalCommand(_ command: String) -> String {
        func quote(_ argument: String) -> String {
            "'" + argument.replacingOccurrences(of: "'", with: "'\\''") + "'"
        }
        // Run the original in its own shell so exec, exit and set -e keep their semantics.
        let wrapper = #"/bin/sh -c "$1"; status=$?; printf '%s\n' "$status" > "$2"; exit "$status""#
        return ["/bin/sh", "-c", wrapper, "station-setup", command, statusFile.path]
            .map(quote).joined(separator: " ")
    }

    public func exitCode() -> UInt32? {
        guard let bytes = try? Data(contentsOf: statusFile), bytes.count <= 4,
              bytes.last == 10, let digits = String(data: bytes.dropLast(), encoding: .ascii),
              let code = UInt8(digits) else { return nil }
        return UInt32(code)
    }
}
