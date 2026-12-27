import Darwin
import Foundation

func aliasAcceptance(_ home: URL, _ plist: URL, _ template: Data) async throws {
  let api = Client()
  let fm = FileManager.default
  let bin = home.appendingPathComponent(".local/bin")
  let alias = bin.appendingPathComponent("parley-service")
  let target = home.appendingPathComponent("opt/homebrew/bin/parley")
  let program = home.appendingPathComponent("program")
  let called = home.appendingPathComponent("uninstall-called")
  try fm.removeItem(at: called)
  let xml = String(decoding: template, as: UTF8.self).replacingOccurrences(
    of: target.path, with: alias.path)
  let content = Data(xml.utf8)
  try content.write(to: plist)
  try fm.setAttributes([.posixPermissions: 0o600], ofItemAtPath: plist.path)
  func link(_ path: String) throws {
    try fm.createSymbolicLink(atPath: alias.path, withDestinationPath: path)
  }
  func rejected(_ line: Int = #line) async throws {
    do {
      _ = try await api.diagnose()
      check(false, "alias", line: line)
    } catch Failure.admin {}
  }
  try await rejected()
  try link(target.path)
  let state = try await api.diagnose()
  check(state.installed && !state.loaded && state.usesAlias && state.permits(.start))
  check(!state.permits(.uninstall))
  do {
    try await api.manage(.uninstall)
    check(false)
  } catch Failure.admin {}
  check(!fm.fileExists(atPath: called.path))
  check(try Data(contentsOf: plist) == content)
  try Data("program = \(alias.path)\n".utf8).write(to: program)
  try await api.manage(.start)
  check(try await api.diagnose().permits(.stop))
  for path in [target.path, alias.path + "-other", alias.path + "\nprogram = " + target.path] {
    try Data("program = \(path)\n".utf8).write(to: program)
    try await rejected()
  }
  try Data("program = \(alias.path)\n".utf8).write(to: program)
  try template.write(to: plist)
  try await rejected()
  for modified in [
    xml + " ", xml.replacingOccurrences(of: "<true/>", with: "<false/>"),
    xml.replacingOccurrences(of: "<string>run", with: "<string>worker"),
    xml.replacingOccurrences(of: alias.path, with: alias.path + "-other"),
  ] {
    try Data(modified.utf8).write(to: plist)
    try await rejected()
  }
  try content.write(to: plist)
  for (path, mode) in [
    (plist, 0o644), (bin, 0o777), (bin.deletingLastPathComponent(), 0o770),
    (target.deletingLastPathComponent(), 0o775), (target, 0o775), (target, 0o644),
  ] {
    var meta = stat()
    check(lstat(path.path, &meta) == 0 && chmod(path.path, mode_t(mode)) == 0)
    try await rejected()
    check(chmod(path.path, meta.st_mode & 0o777) == 0)
  }
  let twin = home.appendingPathComponent("extra-hard-link")
  try fm.linkItem(at: target, to: twin)
  try await rejected()
  try fm.removeItem(at: twin)
  let hop = home.appendingPathComponent("hop")
  try fm.createSymbolicLink(at: hop, withDestinationURL: target)
  try fm.removeItem(at: alias)
  for other in [
    hop.path, target.deletingLastPathComponent().path + "/./parley", target.path + "-alt",
    "../../opt/homebrew/bin/parley",
  ] {
    try link(other)
    try await rejected()
    try fm.removeItem(at: alias)
  }
  try fm.copyItem(at: target, to: alias)
  try await rejected()
  try fm.removeItem(at: alias)
  try link(target.path)
  for path in [target, bin, target.deletingLastPathComponent(), plist] {
    let moved = home.appendingPathComponent("moved-unit-path")
    try fm.moveItem(at: path, to: moved)
    try await rejected()
    try fm.createSymbolicLink(at: path, withDestinationURL: moved)
    try await rejected()
    try fm.removeItem(at: path)
    try fm.moveItem(at: moved, to: path)
  }
  try await api.manage(.stop)
  check(try await !api.diagnose().loaded)
  check(try Data(contentsOf: plist) == content)
  check(!fm.fileExists(atPath: called.path))
  print(
    "OK • ścisły wariant aliasu, uprawnienia, brak łańcuchów, zgodność z launchctl i zakaz usuwania"
  )
}
