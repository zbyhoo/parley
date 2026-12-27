import Darwin
import Foundation

struct Client: Sendable {
  static let home = URL(
    fileURLWithPath: ProcessInfo.processInfo.environment["HOME"] ?? NSHomeDirectory(),
    isDirectory: true)
  #if FIXTURE
    static let executable = "/opt/homebrew/bin/parley"
    static let path = home.path + "/bin:/usr/bin:/bin"
  #else
    static let executable = "/opt/homebrew/bin/parley"
    static let path =
      "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin:" + home.path + "/.local/bin:"
      + home.path + "/.npm-global/bin"
  #endif
  static var environment: [String: String] {
    var env = ProcessInfo.processInfo.environment.filter {
      [
        "HOME", "USER", "LOGNAME", "TMPDIR", "LANG", "LC_ALL", "CODEX_HOME", "CLAUDE_CONFIG_DIR",
        "PI_CODING_AGENT_DIR", "PARLEY_MONITOR_DIRS", "PARLEY_LOG", "PARLEY_WORKER",
        "CFFIXED_USER_HOME", "SSH_AUTH_SOCK",
      ].contains($0.key)
    }
    env["PATH"] = path
    env["LANG"] = "pl_PL.UTF-8"
    env["TERM"] = "xterm-256color"
    env["SHELL"] = "/bin/zsh"
    return env
  }

  private func bridge<T: Decodable & Sendable>(_ s: String) throws -> T {
    guard let ptr = s.withCString({ parley_read($0) }) else {
      throw s == "plans" ? Failure.policy : Failure.response
    }
    defer { parley_release(ptr) }
    return try JSONDecoder().decode(T.self, from: Data(bytes: ptr, count: strlen(ptr)))
  }
  func read(_ q: Query) async throws -> Snapshot {
    try await Task.detached(priority: .utility) {
      try bridge(String(decoding: JSONEncoder().encode(q), as: UTF8.self))
    }.value
  }
  func monitorCount() async throws -> Int {
    try await Task.detached(priority: .utility) { try bridge("count") as Int }.value
  }
  func plans() async throws -> [Plan] {
    try await Task.detached { try bridge("plans") as [Plan] }.value
  }

  private static func execute(_ cmd: Command, _ dir: URL) throws -> Data {
    let seconds = if case .memory(.index, _) = cmd { 1800 } else { 15 }
    let (rc, bytes) = try invoke(executable, cmd.arguments(), dir, seconds)
    guard rc == 0 else {
      if case .ping = cmd { throw Failure.offline }
      throw Failure.operation
    }
    return bytes
  }

  private static func invoke(_ binary: String, _ args: [String], _ dir: URL, _ seconds: Int) throws
    -> (Int32, Data)
  {
    let p = Process()
    let pipe = Pipe()
    p.executableURL = URL(fileURLWithPath: binary)
    p.arguments = args
    p.currentDirectoryURL = dir
    p.environment = environment
    p.standardInput = FileHandle.nullDevice
    p.standardOutput = pipe
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch { throw Failure.cli }
    let fd = pipe.fileHandleForReading.fileDescriptor
    guard fcntl(fd, F_SETFL, O_NONBLOCK) != -1 else {
      p.terminate()
      throw Failure.operation
    }
    var bytes = Data()
    var buffer = [UInt8](repeating: 0, count: 65536)
    var poller = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
    let deadline = ContinuousClock.now.advanced(by: .seconds(seconds))
    while true {
      let n = Darwin.read(fd, &buffer, buffer.count)
      if n > 0 {
        bytes.append(buffer, count: n)
      } else if !p.isRunning {
        // A short-lived child may exit between read(EAGAIN) and this
        // status check. Drain the final bytes before decoding JSON.
        let last = Darwin.read(fd, &buffer, buffer.count)
        if last > 0 {
          bytes.append(buffer, count: last)
          continue
        }
        break
      } else if n == 0 {
        usleep(5000)
      } else {
        _ = poll(&poller, 1, 80)
      }
      if ContinuousClock.now > deadline || bytes.count > 64 * 1024 * 1024 {
        if p.isRunning { p.terminate() }
        throw Failure.limit
      }
    }
    guard p.terminationReason == .exit else { throw Failure.operation }
    return (p.terminationStatus, bytes)
  }
  func text(_ cmd: Command, _ dir: URL) async throws -> String {
    try await Task.detached {
      String(decoding: try Self.execute(cmd, dir), as: UTF8.self).trimmingCharacters(
        in: .whitespacesAndNewlines)
    }.value
  }
  func models(_ dir: URL, refresh: Bool = false) async throws -> [Provider] {
    try await Task.detached {
      let data = try Self.execute(.models(refresh), dir)
      guard let raw = try JSONSerialization.jsonObject(with: data) as? [String: [String: Any]]
      else { throw Failure.response }
      return raw.keys.sorted().map { key in
        let v = raw[key]!
        let row = Record(v)
        let models = (v["models"] as? [Any] ?? []).compactMap {
          $0 as? String ?? ($0 as? [String: Any])?["id"] as? String
        }
        return Provider(
          id: key, installed: row.b("installed"), coordinator: row.b("coordinator"), models: models,
          efforts: v["efforts"] as? [String] ?? [], source: row.s("source"),
          preferred: row.s("configured_model"))
      }
    }.value
  }
  func run(_ cmd: Command, _ dir: URL) async throws -> [Record] {
    try await Task.detached {
      let data = try Self.execute(cmd, dir)
      switch cmd {
      case .logs, .schedule(.list):
        return try data.split(separator: 10).map {
          guard let obj = try JSONSerialization.jsonObject(with: Data($0)) as? [String: Any] else {
            throw Failure.response
          }
          return Record(obj)
        }
      default:
        let raw = try JSONSerialization.jsonObject(with: data)
        if let rows = raw as? [[String: Any]] { return rows.map(Record.init) }
        if let row = raw as? [String: Any] { return [Record(row)] }
        throw Failure.response
      }
    }.value
  }
}

extension Client {
  private static let label = "org.parley.runtime"
  private static let domain = "gui/\(geteuid())"
  private static var plist: URL {
    home.appendingPathComponent("Library/LaunchAgents/" + label + ".plist")
  }
  private enum AdminCommand {
    case printUnit, template, status, install, uninstall, start, stop
    func run() throws -> (Int32, Data) {
      #if FIXTURE
        let cli = home.path + "/bin/admin-parley"
        let manager = home.path + "/bin/launchctl"
      #else
        let cli = executable
        let manager = "/bin/launchctl"
      #endif
      let argv: [String]
      let binary: String
      switch self {
      case .printUnit:
        binary = manager
        argv = ["print", domain + "/" + label]
      case .template:
        binary = cli
        argv = ["service", "install", "--dry-run", "macos"]
      case .status:
        binary = cli
        argv = ["service", "status"]
      case .install:
        binary = cli
        argv = ["service", "install"]
      case .uninstall:
        binary = cli
        argv = ["service", "uninstall"]
      case .start:
        binary = manager
        argv = ["bootstrap", domain, plist.path]
      case .stop:
        binary = manager
        argv = ["bootout", domain + "/" + label]
      }
      return try invoke(binary, argv, home, 12)
    }
  }

  private static func checkUnit() throws -> UnitState {
    try ServiceUnit.checkFolders()
    let contents = try ServiceUnit.contents(of: plist)
    let installed = contents != nil
    let program = try ServiceUnit.validate(contents)
    let usesAlias = program.userLink != nil
    if let contents {
      let (status, reference) = try AdminCommand.template.run()
      guard status == 0 else { throw Failure.admin }
      try program.verify(contents, template: reference)
    }
    let (rc, data) = try AdminCommand.printUnit.run()
    // 113 is launchctl's "service not found". Other failures, including
    // lack of access to the login domain, must not look like absence.
    guard rc == 0 || rc == 113 else { throw Failure.admin }
    if rc == 0 {
      guard installed, let report = String(data: data, encoding: .utf8) else { throw Failure.admin }
      let lines = report.components(separatedBy: .newlines).map {
        $0.trimmingCharacters(in: .whitespaces)
      }
      func matches(_ key: String, _ allowed: [String]) -> Bool {
        let fields = lines.filter { $0.hasPrefix(key + " = ") }
        guard fields.count == 1 else { return false }
        return allowed.contains { fields[0].utf8.elementsEqual((key + " = " + $0).utf8) }
      }
      let programs = usesAlias ? [ServiceUnit.alias] : program.paths
      guard matches("path", [plist.path]), matches("program", programs) else { throw Failure.admin }
    }
    try ServiceUnit.checkFolders()
    guard try ServiceUnit.contents(of: plist) == contents,
      try ServiceUnit.validate(contents) == program
    else { throw Failure.admin }
    return UnitState(installed: installed, loaded: rc == 0, usesAlias: usesAlias, program: program)
  }
  func diagnose() async throws -> UnitState {
    try await Task.detached { try Self.checkUnit() }.value
  }
  func manage(_ op: ServiceAction) async throws {
    try await Task.detached {
      let current = try Self.checkUnit()
      guard current.permits(op) else { throw Failure.admin }
      let cmd: AdminCommand
      switch op {
      case .install: cmd = .install
      case .start: cmd = .start
      case .stop: cmd = .stop
      case .uninstall: cmd = .uninstall
      }
      let slot: Int32
      if op == .stop || op == .uninstall {
        slot = parley_idle(op == .stop ? 1 : 0)
        guard slot >= 0 else { throw Failure.active }
      } else {
        slot = -1
      }
      defer { if slot >= 0 { close(slot) } }
      if op == .stop {
        struct Ping: Decodable { let status: String, version: Int, queued: Int }
        let (rc, data) = try AdminCommand.status.run()
        guard rc == 0, let ping = try? JSONDecoder().decode(Ping.self, from: data),
          ping.status == "running", ping.version == 1, ping.queued == 0
        else { throw Failure.active }
      }
      if op == .stop || op == .uninstall {
        guard try Self.checkUnit() == current else { throw Failure.admin }
      }
      guard try cmd.run().0 == 0 else { throw Failure.admin }
      for _ in 0..<12 {
        if let updated = try? Self.checkUnit(), updated == op.expected(after: current) { return }
        usleep(100000)
      }
      throw Failure.admin
    }.value
  }
}
