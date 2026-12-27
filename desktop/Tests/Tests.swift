import Darwin
import Foundation

func check(_ value: Bool, _ why: String = #function, line: Int = #line) {
  if !value { fatalError("Test \(why), wiersz \(line)") }
}

@main struct Tests {
  static func main() async throws {
    let dir = URL(fileURLWithPath: FileManager.default.currentDirectoryPath)
    let binaryDir = URL(fileURLWithPath: CommandLine.arguments[0]).deletingLastPathComponent()
    let env = ProcessInfo.processInfo.environment
    guard dir.path == env["HOME"], env["CFFIXED_USER_HOME"] == dir.path,
      env["PARLEY_MONITOR_DIRS"] == dir.path, dir.lastPathComponent.hasPrefix("f."),
      dir.deletingLastPathComponent().path == binaryDir.path,
      binaryDir.lastPathComponent == "target",
      FileManager.default.isExecutableFile(atPath: dir.appendingPathComponent("bin/codex").path)
    else { throw Failure.invalid }

    if Array(CommandLine.arguments.dropFirst()) == ["--opt-in", "diagnose"] {
      await Probe.main()
      return
    }
    let sample = try JSONDecoder().decode(
      Sample.self, from: Data(#"{"bucket":1,"tools":0,"total":3,"output":2,"report_ms":123}"#.utf8))
    check(sample.reportMS == 123)
    if CommandLine.arguments.contains("--admin") {
      try await adminAcceptance(dir)
      return
    }
    for input in ["--team-write", "-c", "a b", "a\n", "--background", "a\0b", "../local", "a;sh"] {
      check(!Validation.model(input))
    }
    check(Validation.model("meta/muse-glimmer-1.5"))
    for input in ["!echo", " /exit", "a\u{1}c", "hello\r!", "\u{1b}[201~", " \n!ls", "\tX"] {
      check(!Validation.message(input))
    }
    check(Validation.message("Sprawdź README.\nPrześlij wynik."))
    let cmd = Command.chat("codex", "gpt-6", true, true)
    check(
      try cmd.arguments() == [
        "codex", "--no-monitor", "--private", "--background", "--model", "gpt-6",
      ])
    for bad in [
      Command.chat("agy", "", false, false), .chat("pi", "--team-write", false, false),
      .resume("--team-write", false), .control(.stop, "/tmp"), .submit("x", "y", "--no-monitor"),
      .add("3d", "pi", "pi", "--no-monitor"),
    ] {
      check((try? bad.arguments()) == nil)
    }
    var term = Console()
    term.consume(Data("Zażółć\r\nabc\u{1b}[2D!".utf8))
    check(term.text.hasPrefix("Zażółć\na!c"))
    term.consume(Data("\u{1b}[2J\u{1b}[H\u{1b}]52;c;PWN\u{7}Wybierz\u{1b}[?2004h".utf8))
    check(term.text.hasPrefix("Wybierz") && !term.text.contains("PWN") && term.paste)
    let data = Array("Ź".utf8)
    term.consume(Data(data.prefix(1)))
    term.consume(Data(data.suffix(1)))
    check(term.text.contains("Ź"))
    check(term.response.isEmpty)
    term.consume(Data("\u{1b}[6n".utf8))
    check(term.response.hasSuffix("R"))
    print("OK • walidacja, komendy i ekran")
    try await integration()
  }
}
