import Darwin
import Foundation

// Separate executable. No arbitrary prompt, model, directory or executable
// arguments. Use the same client, transport and answer parser as Parley.app.
#if !FIXTURE
  @main
#endif
struct Probe {
  enum Issue: String, Error {
    case arguments, cli, scratch, service, diagnose, monitor, trust, provider, response, answer,
      limit, tools
  }
  static let request = "Nie używaj żadnych narzędzi. Odpowiedz wyłącznie PARLEY_DESKTOP_OK."

  static func main() async {
    umask(0o077)
    // Only the fixed verdict may reach the caller, including on failure.
    guard let sink = FileHandle(forWritingAtPath: "/dev/null") else { exit(1) }
    let verdict = dup(STDOUT_FILENO)
    guard verdict >= 0, fcntl(verdict, F_SETFD, FD_CLOEXEC) != -1,
      dup2(sink.fileDescriptor, STDERR_FILENO) >= 0,
      dup2(sink.fileDescriptor, STDOUT_FILENO) >= 0
    else { exit(1) }
    let result: String
    do {
      try await check(Array(CommandLine.arguments.dropFirst()))
      result = "PASS"
    } catch let issue as Issue { result = "FAIL " + issue.rawValue } catch {
      result = "FAIL provider"
    }
    try? FileHandle(fileDescriptor: verdict, closeOnDealloc: true).write(
      contentsOf: Data((result + "\n").utf8))
    exit(result == "PASS" ? 0 : 1)
  }

  static func check(_ args: [String]) async throws {
    guard args.count == 2, args[0] == "--opt-in" else { throw Issue.arguments }
    let client = Client()
    let host = args[1]
    switch host {
    case "diagnose":
      guard let unit = try? await client.diagnose(), unit.installed, unit.loaded else {
        throw Issue.diagnose
      }
    case "service":
      guard let ping = try? await client.run(.ping, Client.home).first,
        ping.s("status") == "running", ping.n("version") == 1
      else { throw Issue.service }
    case "monitor":
      guard let count = try? await client.monitorCount(), count >= 0 else { throw Issue.monitor }
    case "codex", "pi", "claude":
      guard (try? await client.text(.version, Client.home)) == "parley 0.17.0" else {
        throw Issue.cli
      }
      let question = Question(host: host, model: host == "pi" ? "meta/muse-glimmer-1.5" : "")
      let folder = try freshRepository()
      defer { try? FileManager.default.removeItem(at: folder) }
      do {
        let response = try await question.run(request, at: folder)
        guard !response.usedTools else { throw Issue.tools }
        guard response.text.trimmingCharacters(in: .whitespacesAndNewlines) == "PARLEY_DESKTOP_OK"
        else { throw Issue.answer }
      } catch Failure.trust { throw Issue.trust } catch Failure.response {
        throw Issue.response
      } catch Failure.limit { throw Issue.limit }
    default: throw Issue.arguments
    }
  }

  static func freshRepository() throws -> URL {
    guard
      let target = Bundle.main.executableURL?.resolvingSymlinksInPath().deletingLastPathComponent(),
      target.lastPathComponent == "target"
    else { throw Issue.scratch }
    let scratch = target.appendingPathComponent("scratch", isDirectory: true)
    guard mkdir(scratch.path, 0o700) == 0 || errno == EEXIST else { throw Issue.scratch }
    var meta = stat()
    guard lstat(scratch.path, &meta) == 0, meta.st_uid == geteuid(),
      meta.st_mode & S_IFMT == S_IFDIR,
      meta.st_mode & 0o077 == 0
    else { throw Issue.scratch }
    let folder = scratch.appendingPathComponent("probe-" + UUID().uuidString, isDirectory: true)
    guard mkdir(folder.path, 0o700) == 0 else { throw Issue.scratch }
    // An empty, unborn Git repository. No templates, hooks, remotes, user
    // projects, commits, trust settings or shell startup files are involved.
    let git = folder.appendingPathComponent(".git")
    do {
      for path in ["objects/info", "objects/pack", "refs/heads", "refs/tags"] {
        try FileManager.default.createDirectory(
          at: git.appendingPathComponent(path), withIntermediateDirectories: true)
      }
      try Data("ref: refs/heads/main\n".utf8).write(
        to: git.appendingPathComponent("HEAD"), options: .withoutOverwriting)
      try Data("[core]\n\trepositoryformatversion = 0\n\tbare = false\n".utf8).write(
        to: git.appendingPathComponent("config"), options: .withoutOverwriting)
      return folder
    } catch {
      try? FileManager.default.removeItem(at: folder)
      throw Issue.scratch
    }
  }
}
