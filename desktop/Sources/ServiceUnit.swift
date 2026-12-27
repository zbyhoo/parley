import Darwin
import Foundation

// Only the first ProgramArguments string may differ from the CLI template.
// The alias is inspected as data. It is never executed by the application.
enum ServiceUnit {
  #if FIXTURE
    // Mirror /opt under the isolated test HOME. No host paths for admin tests.
    private static let opt = Client.home.path + "/opt"
    static let executable = Client.home.path + Client.executable
  #else
    private static let opt = "/opt"
    static let executable = Client.executable
  #endif
  private static let aliasName = "parley-service"
  private static let bin = Client.home.appendingPathComponent(".local/bin", isDirectory: true)
  static let alias = bin.appendingPathComponent(aliasName, isDirectory: false).path
  private static let flags = O_RDONLY | O_CLOEXEC | O_NOFOLLOW_ANY | O_NONBLOCK

  // POSIX mode bits do not include additional permissions granted by macOS ACLs.
  // Leave harmless deny rules (including the usual HOME delete protection) alone.
  private static func checkACL(_ list: acl_t?) throws {
    guard let acl = list else {
      guard errno == ENOENT else { throw Failure.admin }
      return
    }
    defer { acl_free(UnsafeMutableRawPointer(acl)) }
    var entry: acl_entry_t?
    var index = ACL_FIRST_ENTRY.rawValue
    while acl_get_entry(acl, index, &entry) == 0 {
      var tag = ACL_UNDEFINED_TAG
      guard let entry, acl_get_tag_type(entry, &tag) == 0 else { throw Failure.admin }
      index = ACL_NEXT_ENTRY.rawValue
      if tag == ACL_EXTENDED_DENY { continue }
      var rights: acl_permset_t?
      guard tag == ACL_EXTENDED_ALLOW, acl_get_permset(entry, &rights) == 0, let rights else {
        throw Failure.admin
      }
      for permission in [
        ACL_WRITE_DATA, ACL_APPEND_DATA, ACL_DELETE, ACL_DELETE_CHILD,
        ACL_WRITE_ATTRIBUTES, ACL_WRITE_EXTATTRIBUTES, ACL_WRITE_SECURITY, ACL_CHANGE_OWNER,
      ] {
        guard acl_get_perm_np(rights, permission) == 0 else { throw Failure.admin }
      }
    }
  }

  static func contents(of plist: URL) throws -> Data? {
    var meta = stat()
    if lstat(plist.path, &meta) != 0 {
      guard errno == ENOENT else { throw Failure.admin }
      return nil
    }
    guard meta.st_mode & S_IFMT == S_IFREG else { throw Failure.admin }
    let fd = open(plist.path, flags)
    guard fd >= 0 else { throw Failure.admin }
    let file = FileHandle(fileDescriptor: fd, closeOnDealloc: true)
    guard fstat(fd, &meta) == 0, meta.st_uid == geteuid(), meta.st_nlink == 1,
      meta.st_mode & S_IFMT == S_IFREG, meta.st_mode & 0o7777 == 0o600,
      meta.st_size > 0, meta.st_size < 65536
    else { throw Failure.admin }
    try checkACL(acl_get_fd_np(fd, ACL_TYPE_EXTENDED))
    guard let data = try? file.read(upToCount: 65536), data.count == meta.st_size else {
      throw Failure.admin
    }
    return data
  }

  private static func arguments(_ path: String) -> Data {
    let escaped = path.replacingOccurrences(of: "&", with: "&amp;")
      .replacingOccurrences(of: "<", with: "&lt;").replacingOccurrences(of: ">", with: "&gt;")
    return Data(
      "<key>ProgramArguments</key><array><string>\(escaped)</string><string>service</string><string>run</string></array>"
        .utf8)
  }

  // Keep the program and both possible links stable across CLI/launchctl calls.
  struct Identity: Equatable, Sendable {
    let device: dev_t
    let inode: ino_t
    let seconds: Int
    let nanos: Int
    init(_ info: stat) {
      device = info.st_dev
      inode = info.st_ino
      seconds = info.st_ctimespec.tv_sec
      nanos = info.st_ctimespec.tv_nsec
    }
  }

  struct Program: Equatable, Sendable {
    let binary: Identity
    let brewLink: Identity?
    let userLink: Identity?
    var paths: [String] { brewLink == nil ? [executable] : [executable, cellarBinary] }

    func verify(_ data: Data, template: Data) throws {
      var expected = template
      guard let field = paths.compactMap({ template.range(of: arguments($0)) }).first else {
        throw Failure.admin
      }
      if userLink != nil { expected.replaceSubrange(field, with: arguments(alias)) }
      guard data == expected else { throw Failure.admin }
    }
  }

  private static let brew = opt + "/homebrew"
  private static let formula = "Cellar/parley"
  private static let version = formula + "/0.17.0"
  private static let cellarTarget = version + "/bin/parley"
  private static let cellarBinary = brew + "/" + cellarTarget

  enum BrewNode {
    case opt, directory, sharedDirectory, link, binary

    func accepts(_ info: stat, root: uid_t = 0, admin: gid_t = 80) -> Bool {
      let mode = info.st_mode & 0o7777
      let kind = info.st_mode & S_IFMT
      guard info.st_uid == (self == .opt ? root : geteuid()) else { return false }
      switch self {
      case .opt, .directory: return kind == S_IFDIR && mode == 0o755
      case .sharedDirectory: return kind == S_IFDIR && mode == 0o775 && info.st_gid == admin
      case .link:
        return kind == S_IFLNK && mode == 0o755 && info.st_gid == admin && info.st_nlink == 1
      case .binary: return kind == S_IFREG && mode == 0o555 && info.st_nlink == 1
      }
    }

    func validate(_ info: stat) throws {
      #if FIXTURE
        // Model root and admin under target without privileged chown/chgrp.
        let valid = accepts(info, root: geteuid(), admin: getegid())
      #else
        let valid = accepts(info)
      #endif
      guard valid else { throw Failure.admin }
    }
  }

  @discardableResult
  private static func checkedPath(
    _ path: String, directory: Bool = true, userOnly: Bool = false, node: BrewNode? = nil
  ) throws -> Identity {
    let fd = open(path, flags | (directory ? O_DIRECTORY : 0))
    guard fd >= 0 else { throw Failure.admin }
    defer { close(fd) }
    var meta = stat()
    guard fstat(fd, &meta) == 0 else { throw Failure.admin }
    if let node {
      try node.validate(meta)
    } else {
      guard meta.st_mode & 0o022 == 0,
        meta.st_uid == geteuid() || (!userOnly && meta.st_uid == 0)
      else { throw Failure.admin }
    }
    if !directory {
      guard meta.st_mode & S_IFMT == S_IFREG, meta.st_nlink == 1,
        meta.st_mode & 0o6000 == 0, access(path, X_OK) == 0
      else { throw Failure.admin }
    }
    try checkACL(acl_get_fd_np(fd, ACL_TYPE_EXTENDED))
    return Identity(meta)
  }

  static func checkFolders() throws {
    let home = Client.home.path
    #if !FIXTURE
      guard home.hasPrefix("/"), home != "/" else { throw Failure.admin }
      try checkedPath("/")
      var ancestor = ""
      for part in home.split(separator: "/").dropLast() {
        guard part != "." && part != ".." else { throw Failure.admin }
        ancestor += "/" + part
        try checkedPath(ancestor)
      }
    #endif
    try checkedPath(home, userOnly: true)
    for folder in [home + "/Library", home + "/Library/LaunchAgents"] {
      var meta = stat()
      if lstat(folder, &meta) != 0 && errno == ENOENT { break }
      try checkedPath(folder, userOnly: true)
    }
  }

  private static func checkedLink(
    _ parent: Int32, _ name: String, path: String, target: String, node: BrewNode? = nil
  ) throws -> Identity {
    var meta = stat()
    guard fstatat(parent, name, &meta, AT_SYMLINK_NOFOLLOW) == 0,
      meta.st_mode & S_IFMT == S_IFLNK, meta.st_nlink == 1,
      meta.st_uid == geteuid(), meta.st_mode & 0o022 == 0
    else { throw Failure.admin }
    try node?.validate(meta)
    let id = Identity(meta)
    try checkACL(acl_get_link_np(path, ACL_TYPE_EXTENDED))
    // Compare the literal bytes before following the path. One extra byte
    // distinguishes an exact match from a truncated longer target.
    var raw = [UInt8](repeating: 0, count: target.utf8.count + 1)
    let n = readlinkat(parent, name, &raw, raw.count)
    guard n == target.utf8.count, raw.prefix(n).elementsEqual(target.utf8),
      lstat(path, &meta) == 0, Identity(meta) == id
    else { throw Failure.admin }
    return id
  }

  static func validate(_ data: Data?) throws -> Program {
    let parent = open(brew + "/bin", flags | O_DIRECTORY)
    guard parent >= 0 else { throw Failure.admin }
    defer { close(parent) }
    var meta = stat()
    guard fstatat(parent, "parley", &meta, AT_SYMLINK_NOFOLLOW) == 0 else { throw Failure.admin }
    let brewLink: Identity?
    let binary: Identity
    switch meta.st_mode & S_IFMT {
    case S_IFREG:
      for path in [opt, brew, brew + "/bin"] { try checkedPath(path) }
      brewLink = nil
      binary = try checkedPath(executable, directory: false)
    case S_IFLNK:
      try checkedPath(opt, node: .opt)
      try checkedPath(brew, node: .directory)
      try checkedPath(brew + "/bin", node: .sharedDirectory)
      try checkedPath(brew + "/Cellar", node: .sharedDirectory)
      for suffix in [formula, version, version + "/bin"] {
        try checkedPath(brew + "/" + suffix, node: .directory)
      }
      brewLink = try checkedLink(
        parent, "parley", path: executable, target: "../" + cellarTarget, node: .link)
      binary = try checkedPath(cellarBinary, directory: false, node: .binary)
    default: throw Failure.admin
    }
    guard Identity(meta) == (brewLink ?? binary) else { throw Failure.admin }
    var userLink: Identity?
    if data?.range(of: arguments(alias)) != nil {
      try checkedPath(Client.home.path + "/.local", userOnly: true)
      try checkedPath(bin.path, userOnly: true)
      let fd = open(bin.path, flags | O_DIRECTORY)
      guard fd >= 0 else { throw Failure.admin }
      defer { close(fd) }
      userLink = try checkedLink(fd, aliasName, path: alias, target: executable)
    }
    // Only now follow the verified links. Every entry point must reach
    // the same file opened via the independent no-follow path.
    for path in userLink == nil ? [executable] : [executable, alias] {
      guard fstatat(AT_FDCWD, path, &meta, 0) == 0, Identity(meta) == binary else {
        throw Failure.admin
      }
    }
    return Program(binary: binary, brewLink: brewLink, userLink: userLink)
  }
}
