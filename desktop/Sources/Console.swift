import Darwin
import Foundation

// A bounded text screen. No links, clipboard, images, title changes or OSC commands.
struct Console {
  static let width = 100, height = 30
  private static let blank = Array(repeating: " ", count: width)
  private var grid = Array(repeating: blank, count: height)
  private var previous = [String]()
  private var x = 0, y = 0, savedX = 0, savedY = 0, top = 0, bottom = height - 1
  private var state = 0, csi = "", bytes = [UInt8]()
  private var reverse = false
  private var highlights = Set<Int>()
  var paste = false, response = ""
  private func line(_ i: Int) -> String {
    var row = grid[i]
    if let col = row.indices.first(where: { highlights.contains(i * Self.width + $0) }) {
      if col > 0 && row[col - 1] == " " { row[col - 1] = "▸" } else { row[col] = "▸" + row[col] }
    }
    while row.last == " " { row.removeLast() }
    return row.joined()
  }
  var text: String {
    var rows = previous + (0..<Self.height).map(line)
    while rows.last == "" { rows.removeLast() }
    return rows.joined(separator: "\n")
  }
  mutating func consume(_ data: Data) {
    bytes.append(contentsOf: data)
    var end = bytes.count
    if let lead = bytes.indices.reversed().prefix(4).first(where: { bytes[$0] & 0xc0 != 0x80 }) {
      let b = bytes[lead]
      let size = b >= 240 ? 4 : b >= 224 ? 3 : b >= 192 ? 2 : 1
      if end - lead < size { end = lead }
    }
    let string = String(decoding: bytes[..<end], as: UTF8.self)
    bytes.removeFirst(end)
    for u in string.unicodeScalars {
      switch state {
      case 1:
        state = 0
        switch u {
        case "[":
          state = 2
          csi = ""
        case "]", "P", "_", "^", "X": state = 3
        case "(", ")", "*", "+": state = 5
        case "7":
          savedX = x
          savedY = y
        case "8":
          x = savedX
          y = savedY
        case "D": advance()
        case "M": if y == top { scroll(false) } else { y = max(0, y - 1) }
        case "c": self = Console()
        default: break
        }
      case 2:
        if u.value >= 64 && u.value <= 126 {
          state = 0
          escape(u)
        } else if csi.utf8.count < 96 {
          csi.unicodeScalars.append(u)
        }
      case 3: if u.value == 7 || u.value == 156 { state = 0 } else if u.value == 27 { state = 4 }
      case 4: state = u == "\\" ? 0 : 3
      case 5: state = 0
      default:
        switch u.value {
        case 27: state = 1
        case 13: x = 0
        case 10, 11, 12: advance()
        case 8: x = max(0, x - 1)
        case 9: x = min(Self.width - 1, (x / 8 + 1) * 8)
        case 0...31, 127...159, 0x202a...0x202e, 0x2066...0x2069: break
        default:
          if CharacterSet.nonBaseCharacters.contains(u) && x > 0 {
            grid[y][x - 1].unicodeScalars.append(u)
            continue
          }
          if x >= Self.width {
            x = 0
            advance()
          }
          let key = y * Self.width + x
          if reverse { highlights.insert(key) } else { highlights.remove(key) }
          grid[y][x] = String(u)
          x += 1
          if (u.properties.isEmojiPresentation || (0x4e00...0x9fff).contains(u.value))
            && x < Self.width
          {
            grid[y][x] = ""
            x += 1
          }
        }
      }
    }
  }
  private mutating func advance() {
    if y == bottom { scroll(true) } else { y = min(Self.height - 1, y + 1) }
  }
  private mutating func scroll(_ forward: Bool) {
    if forward && top == 0 && bottom == Self.height - 1 {
      previous.append(line(0))
      if previous.count > 500 { previous.removeFirst(100) }
    }
    grid.remove(at: forward ? top : bottom)
    grid.insert(Self.blank, at: forward ? bottom : top)
    highlights.removeAll()
  }
  private mutating func clear(_ row: Int, _ range: Range<Int>) {
    for i in range {
      grid[row][i] = " "
      highlights.remove(row * Self.width + i)
    }
  }
  private mutating func escape(_ final: Unicode.Scalar) {
    let w = Self.width
    let h = Self.height
    let p = csi.trimmingCharacters(in: CharacterSet(charactersIn: "?>")).components(
      separatedBy: ";"
    ).map { min(999, max(0, Int($0) ?? 0)) }
    let n = max(1, p[0])
    let second = p.count > 1 ? p[1] : 0
    let cursor = min(w - 1, x)
    switch final {
    case "H", "f":
      y = min(h - 1, n - 1)
      x = max(0, min(w - 1, second - 1))
    case "d": y = min(h - 1, n - 1)
    case "G", "`": x = min(w - 1, n - 1)
    case "A": y = max(0, y - n)
    case "B", "e": y = min(h - 1, y + n)
    case "C", "a": x = min(w - 1, x + n)
    case "D": x = max(0, x - n)
    case "E":
      x = 0
      y = min(h - 1, y + n)
    case "F":
      x = 0
      y = max(0, y - n)
    case "J":
      if p[0] == 0 {
        clear(y, cursor..<w)
        for i in y + 1..<h { clear(i, 0..<w) }
      }
      if p[0] == 1 {
        clear(y, 0..<cursor + 1)
        for i in 0..<y { clear(i, 0..<w) }
      }
      if p[0] == 2 {
        grid = Array(repeating: Self.blank, count: h)
        highlights.removeAll()
      }
      if p[0] == 3 { previous = [] }
    case "K": clear(y, (p[0] == 0 ? cursor : 0)..<(p[0] == 1 ? cursor + 1 : w))
    case "X": clear(y, cursor..<min(w, cursor + n))
    case "P", "@":
      for _ in 0..<min(n, w - cursor) {
        if final == "P" {
          grid[y].remove(at: cursor)
          grid[y].append(" ")
        } else {
          grid[y].removeLast()
          grid[y].insert(" ", at: cursor)
        }
      }
    case "r":
      top = min(n - 1, h - 1)
      bottom = min(h - 1, max(top, second == 0 ? h - 1 : second - 1))
      x = 0
      y = 0
    case "L", "M", "S", "T":
      let old = top
      if final == "L" || final == "M" { top = y }
      if top <= bottom { for _ in 0..<min(n, h) { scroll(final == "M" || final == "S") } }
      top = old
    case "m":
      for code in p {
        if code == 0 || code == 27 { reverse = false }
        if code == 7 { reverse = true }
      }
    case "h", "l":
      if csi == "?2004" { paste = final == "h" }
      if csi == "?1049" && final == "h" {
        x = 0
        y = 0
        highlights.removeAll()
        grid = Array(repeating: Self.blank, count: h)
      }
    case "s":
      savedX = x
      savedY = y
    case "u":
      x = savedX
      y = savedY
    case "n": if csi == "6" && response.count < 128 { response += "\u{1b}[\(y+1);\(cursor+1)R" }
    case "c": if csi.isEmpty && response.count < 128 { response += "\u{1b}[?1;2c" }
    default: break
    }
  }
}

enum InputKey: String, CaseIterable {
  case up = "↑"
  case down = "↓"
  case left = "←"
  case right = "→"
  case tab = "Tab"
  case space = "Spacja"
  case back = "Usuń znak"
  case escape = "Wróć"
  case enter = "Enter"
  case interrupt = "Przerwij"
  var bytes: String {
    switch self {
    case .up: "\u{1b}[A"
    case .down: "\u{1b}[B"
    case .left: "\u{1b}[D"
    case .right: "\u{1b}[C"
    case .tab: "\t"
    case .space: " "
    case .back: "\u{7f}"
    case .escape: "\u{1b}"
    case .enter: "\r"
    case .interrupt: "\u{3}"
    }
  }
}

// One actor per PTY. No transcript is persisted. Reap only our own direct child.
actor Channel {
  private var pid: pid_t = -1, fd: Int32 = -1
  var processID: Int { Int(pid) }
  private var screen = Console()
  private var dirty = false
  private var stopping: ContinuousClock.Instant?
  func start(_ cmd: Command, at folder: URL) throws {
    guard pid < 0 else { throw Failure.terminal }
    var args = ([Client.executable] + (try cmd.arguments())).map { strdup($0) } + [nil]
    var env = Client.environment.map { strdup($0.key + "=" + $0.value) } + [nil]
    defer { for ptr in args + env { free(ptr) } }
    pid = parley_pty(Client.executable, folder.path, &args, &env, &fd)
    guard pid > 0 else { throw Failure.terminal }
    _ = fcntl(fd, F_SETFL, O_NONBLOCK)
  }
  func update() -> (String?, Bool) {
    guard pid > 0 else { return (nil, false) }
    var buf = [UInt8](repeating: 0, count: 16384)
    for _ in 0..<8 {
      let n = Darwin.read(fd, &buf, buf.count)
      if n <= 0 { break }
      screen.consume(Data(buf.prefix(n)))
      dirty = true
    }
    if !screen.response.isEmpty {
      try? write(screen.response)
      screen.response = ""
    }
    var status: Int32 = 0
    if waitpid(pid, &status, WNOHANG) == pid {
      close(fd)
      fd = -1
      pid = -1
      return (screen.text, false)
    }
    if let stopping, ContinuousClock.now > stopping {
      kill(-pid, SIGKILL)
      self.stopping = nil
    }
    defer { dirty = false }
    return (dirty ? screen.text : nil, true)
  }
  private func write(_ value: String) throws {
    guard pid > 0 else { throw Failure.terminal }
    try Array(value.utf8).withUnsafeBytes { bytes in
      var offset = 0
      let until = ContinuousClock.now.advanced(by: .seconds(2))
      while offset < bytes.count {
        let n = Darwin.write(fd, bytes.baseAddress! + offset, bytes.count - offset)
        if n > 0 {
          offset += n
        } else if errno == EAGAIN && ContinuousClock.now < until {
          usleep(10000)
        } else {
          throw Failure.terminal
        }
      }
    }
  }
  private func verify(_ expected: String?) throws {
    guard let expected else { return }
    let (changed, alive) = update()
    if changed != nil { dirty = true }
    guard alive, !expected.isEmpty, screen.text == expected else { throw Failure.changed }
  }
  func key(_ key: InputKey, expected: String?) throws {
    try verify(expected)
    try write(key.bytes)
  }
  func monitor(_ key: MonitorKey) throws { try write(key.rawValue) }
  func insert(_ text: String, expected: String) throws {
    try verify(expected)
    guard Validation.message(text) else { throw Failure.invalid }
    if screen.paste {
      try write("\u{1b}[200~" + text + "\u{1b}[201~")
    } else {
      try write(text.components(separatedBy: .newlines).joined(separator: " "))
    }
  }
  func stop() {
    guard pid > 0 else { return }
    kill(-pid, SIGHUP)
    stopping = ContinuousClock.now.advanced(by: .seconds(2))
  }
}
enum MonitorKey: String {
  case close = "q"
  case history = "h"
  case tree = "1"
  case teams = "2"
  case ops = "3"
  case stats = "4"
  case memory = "5"
  case mode = "m"
  case scale = "w"
  case pageDown = "\u{1b}[6~"
  case pageUp = "\u{1b}[5~"
}
