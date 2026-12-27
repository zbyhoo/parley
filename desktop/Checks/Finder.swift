import Darwin
import Foundation

// Same PATH and catalog as the release, no FIXTURE compiler switch.
// Fail before running any question if an installed host would shadow a stub.
@main struct FinderTest {
  @MainActor static func main() async {
    let home = Client.home
    let env = ProcessInfo.processInfo.environment
    guard home.lastPathComponent.hasPrefix("f."),
      home.deletingLastPathComponent().lastPathComponent == "target",
      env["PATH"] == "/usr/bin:/bin:/usr/sbin:/sbin", env["CFFIXED_USER_HOME"] == home.path,
      env["PARLEY_MONITOR_DIRS"] == home.path
    else { exit(1) }
    let wanted: Set<String> = ["pi", "claude", "codex"]
    for host in wanted.union(["agy"]) {
      let found = Client.path.split(separator: ":").map { String($0) + "/" + host }.first {
        FileManager.default.isExecutableFile(atPath: $0)
      }
      guard found == home.path + "/.local/bin/" + host else { exit(1) }
    }
    let store = Store()
    await store.bootstrap()
    guard store.version == "parley 0.17.0", store.error.isEmpty,
      Set(store.available.map(\.id)) == wanted,
      store.available.allSatisfy({ $0.models.contains("fixture-" + $0.id) })
    else { exit(1) }
  }
}
