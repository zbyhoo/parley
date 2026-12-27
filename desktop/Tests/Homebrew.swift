import Darwin
import Foundation

// Exercise production numeric IDs directly without changing ownership on disk.
private func homebrewMetadata() {
  typealias Node = ServiceUnit.BrewNode
  var info = stat()
  info.st_nlink = 1
  info.st_mode = S_IFDIR | 0o755
  info.st_uid = 0
  check(Node.opt.accepts(info))
  info.st_uid = geteuid()
  info.st_gid = 80
  info.st_mode = S_IFDIR | 0o775
  check(Node.sharedDirectory.accepts(info) && !Node.directory.accepts(info))
  for (node, mode) in [
    (Node.sharedDirectory, S_IFDIR | 0o775), (.link, S_IFLNK | 0o755),
    (.binary, S_IFREG | 0o555), (.directory, S_IFDIR | 0o755),
  ] {
    info.st_mode = mode
    info.st_uid = geteuid()
    info.st_gid = 80
    check(node.accepts(info))
    info.st_mode |= 0o4000
    check(!node.accepts(info))
    info.st_mode = mode
    info.st_uid = geteuid() &+ 1
    check(!node.accepts(info))
    info.st_uid = geteuid()
    if node == .link || node == .sharedDirectory {
      info.st_gid = 20
      check(!node.accepts(info))
    }
  }
  info.st_mode = S_IFLNK | 0o755
  info.st_nlink = 2
  check(!Node.link.accepts(info))
}

func homebrewAcceptance(_ home: URL, _ plist: URL, _ template: Data) async throws {
  homebrewMetadata()
  let api = Client()
  let fm = FileManager.default
  let aliasUnit = try Data(contentsOf: plist)
  let program = home.appendingPathComponent("program")
  let alias = home.appendingPathComponent(".local/bin/parley-service")
  let brew = home.appendingPathComponent("opt/homebrew")
  let bin = brew.appendingPathComponent("bin")
  let link = bin.appendingPathComponent("parley")
  let cellar = brew.appendingPathComponent("Cellar")
  let formula = cellar.appendingPathComponent("parley")
  let version = formula.appendingPathComponent("0.17.0")
  let tools = version.appendingPathComponent("bin")
  let file = tools.appendingPathComponent("parley")
  let relative = "../Cellar/parley/0.17.0/bin/parley"
  func setLink(_ path: String, _ mode: mode_t = 0o755) throws {
    try fm.createSymbolicLink(atPath: link.path, withDestinationPath: path)
    check(lchmod(link.path, mode) == 0)
  }
  func report(_ path: URL) throws {
    try Data("program = \(path.path)\n".utf8).write(to: program)
  }
  func refused(_ line: Int = #line) async throws {
    do {
      _ = try await api.diagnose()
      check(false, "Homebrew", line: line)
    } catch Failure.admin {}
  }
  try fm.createDirectory(at: tools, withIntermediateDirectories: true)
  try fm.moveItem(at: link, to: file)
  for dir in [brew.deletingLastPathComponent(), brew, formula, version, tools] {
    check(chmod(dir.path, 0o755) == 0)
  }
  for dir in [bin, cellar] { check(chmod(dir.path, 0o775) == 0) }
  check(chmod(file.path, 0o555) == 0)
  try setLink(relative)
  for usesAlias in [false, true] {
    try (usesAlias ? aliasUnit : template).write(to: plist)
    let selected = usesAlias ? alias : link
    try report(selected)
    let ready = try? await api.diagnose()
    check(ready?.permits(.start) == true && ready?.usesAlias == usesAlias)
    check(ready?.permits(.uninstall) == !usesAlias)
    try await api.manage(.start)
    check(try await api.diagnose().loaded)
    try report(usesAlias ? link : alias)
    try await refused()
    try report(file)
    if usesAlias { try await refused() } else { check(try await api.diagnose().loaded) }
    try report(selected)
    for (path, mode) in [
      (bin, 0o777), (cellar, 0o777), (brew, 0o775), (formula, 0o775),
      (version, 0o775), (tools, 0o775), (file, 0o755), (file, 0o557),
    ] {
      var meta = stat()
      check(lstat(path.path, &meta) == 0 && chmod(path.path, mode_t(mode)) == 0)
      try await refused()
      check(chmod(path.path, meta.st_mode & 0o777) == 0)
    }
    let extra = home.appendingPathComponent("extra")
    try fm.linkItem(at: file, to: extra)
    try await refused()
    try fm.removeItem(at: extra)
    for path in [bin, cellar, formula, version, tools, file] {
      try fm.moveItem(at: path, to: extra)
      try fm.createSymbolicLink(at: path, withDestinationURL: extra)
      try await refused()
      try fm.removeItem(at: path)
      try fm.moveItem(at: extra, to: path)
    }
    try fm.removeItem(at: link)
    for other in [
      file.path, "../Cellar/parley/0.17.0/./bin/parley",
      "../Cellar/parley/0.17.1/bin/parley", relative + "x",
    ] {
      try setLink(other)
      try await refused()
      try fm.removeItem(at: link)
    }
    let templateCalled = home.appendingPathComponent("template-called")
    try fm.removeItem(at: templateCalled)
    try setLink(relative, 0o775)
    try await refused()
    check(!fm.fileExists(atPath: templateCalled.path))
    check(lchmod(link.path, 0o755) == 0)
    // The fake launchctl swaps in an identical copy between the two checks.
    let swap = home.appendingPathComponent("swap")
    try fm.copyItem(at: file, to: swap)
    check(chmod(swap.path, 0o555) == 0)
    try await refused()
    check(!fm.fileExists(atPath: swap.path))
    check(try await api.diagnose().loaded)
    try await api.manage(.stop)
    if !usesAlias {
      try await api.manage(.uninstall)
      try fm.removeItem(at: home.appendingPathComponent("uninstall-called"))
      check(chmod(cellar.path, 0o777) == 0)
      do {
        try await api.manage(.install)
        check(false)
      } catch Failure.admin {}
      check(!fm.fileExists(atPath: plist.path))
      check(chmod(cellar.path, 0o775) == 0)
      try await api.manage(.install)
      check(try Data(contentsOf: plist) == template)
    }
  }
  print("OK • Homebrew 0.17.0 z aliasem i bez, dokładny cel, tryby i podmiana pliku")
}
