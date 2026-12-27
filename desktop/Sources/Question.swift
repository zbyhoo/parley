import Darwin
import SwiftUI

struct Answer: Sendable {
  let text: String
  let session: String?
  let usedTools: Bool
}

// Retain only a short overlap for diagnostics split across pipe reads.
// Neither the provider's error text nor paths are passed to the UI.
private struct TrustDiagnostic {
  private var overlap = [UInt8]()
  private(set) var refused = false
  mutating func inspect(_ bytes: ArraySlice<UInt8>) {
    guard !refused else { return }
    let window = overlap + bytes
    let fragment = String(decoding: window, as: UTF8.self).lowercased()
    refused = [
      "not inside a trusted directory", "not in a trusted directory", "directory is not trusted",
      "not a trusted directory",
    ].contains { fragment.contains($0) }
    overlap = Array(window.suffix(48))
  }
}

struct Question: Sendable {
  let host: String, model: String
  var label: String { host.capitalized + " · " + (model.isEmpty ? "model domyślny" : model) }
  func arguments(resume: String? = nil) throws -> [String] {
    guard model.isEmpty || Validation.model(model) else { throw Failure.invalid }
    var args = [host, "--private", "--no-monitor"]
    switch host {
    case "codex":
      args += [
        "exec", "--json", "--sandbox", "read-only", "--ephemeral", "-c",
        "approval_policy=\"never\"", "-c", "mcp_servers={}",
      ]
    case "claude":
      args += [
        "--print", "--output-format", "json", "--strict-mcp-config", "--safe-mode", "--restricted",
        "--disable-slash-commands", "--disallowedTools", "mcp__parley_team", "--permission-mode",
        "dontAsk", "--tools", "Read,Grep,Glob",
      ]
    case "pi":
      args += [
        "--mode", "json", "--offline", "--no-extensions", "--no-skills", "--no-context-files",
        "--no-prompt-templates", "--tools", "read,grep,find,ls", "--provider", "lmstudio", "-p",
      ]
    default: throw Failure.invalid
    }
    if !model.isEmpty { args += ["--model", model] }
    if let resume {
      guard host == "pi", UUID(uuidString: resume) != nil else { throw Failure.invalid }
      args += ["--session", resume]
    }
    if host == "codex" { args.append("-") }
    return args
  }

  static let inputHint = "Wpisz pytanie bez znaków zerowych, do 128 kB."
  static func valid(_ text: String) -> Bool {
    text.utf8.count <= 128000 && !text.utf8.contains(0)
      && !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
  }

  // Never show raw events, diagnostics, reasoning or partial tool output.
  func result(_ data: Data) throws -> Answer {
    var session: String?
    var answer = ""
    var finished = false
    var usedTools = false
    let events = host == "claude" ? [data] : data.split(separator: 10).map { Data($0) }
    for line in events {
      guard let event = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any],
        let type = event["type"] as? String
      else { throw Failure.response }
      if host == "codex" && finished { throw Failure.provider }
      if host == "codex", let item = event["item"] as? [String: Any],
        let kind = item["type"] as? String,
        !["agent_message", "reasoning"].contains(kind)
      {
        usedTools = true
      }
      if host == "pi" && type.hasPrefix("tool_execution_") { usedTools = true }
      switch (host, type) {
      case (_, "error"), (_, "turn.failed"): throw Failure.provider
      case ("codex", "item.completed"):
        guard let item = event["item"] as? [String: Any] else { throw Failure.response }
        if item["type"] as? String != "todo_list" {
          answer = item["type"] as? String == "agent_message" ? item["text"] as? String ?? "" : ""
        }
      case ("codex", "item.started"), ("codex", "item.updated"):
        if (event["item"] as? [String: Any])?["type"] as? String != "todo_list" { answer = "" }
      case ("codex", "turn.started"), ("codex", "thread.started"): answer = ""
      case ("codex", "turn.completed"):
        guard event["error"] == nil || event["error"] is NSNull else { throw Failure.provider }
        for key in ["status", "stop_reason"] {
          if let value = event[key], !(value is NSNull),
            !["done", "success", "completed", "stop", "end_turn"].contains(value as? String ?? "")
          {
            throw Failure.provider
          }
        }
        finished = true
      case ("codex", _): throw Failure.response
      case ("claude", "result"):
        guard event["subtype"] as? String == "success", event["is_error"] as? Bool == false else {
          throw Failure.provider
        }
        if (event["num_turns"] as? Int ?? 1) > 1
          || !(event["permission_denials"] as? [Any] ?? []).isEmpty
        {
          usedTools = true
        }
        answer = event["result"] as? String ?? ""
        finished = true
      case ("pi", "session"):
        if let id = event["id"] as? String, UUID(uuidString: id) != nil { session = id }
      case ("pi", "message_end"):
        guard let msg = event["message"] as? [String: Any], msg["role"] as? String == "assistant"
        else { continue }
        guard (msg["errorMessage"] as? String ?? "").isEmpty,
          let reason = msg["stopReason"] as? String,
          ["stop", "toolUse"].contains(reason)
        else { throw Failure.provider }
        if reason == "toolUse" { usedTools = true }
        finished = reason == "stop"
        let content = msg["content"] as? [[String: Any]] ?? []
        answer = content.compactMap {
          $0["type"] as? String == "text" ? $0["text"] as? String : nil
        }.joined(separator: "\n")
      default: break
      }
    }
    guard finished, !answer.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
      throw Failure.response
    }
    return Answer(text: answer, session: session, usedTools: usedTools)
  }

  func run(_ text: String, at folder: URL, resume: String? = nil) async throws -> Answer {
    guard Self.valid(text) else { throw Failure.invalid }
    var args = ([Client.executable] + (try arguments(resume: resume))).map { strdup($0) } + [nil]
    var env = Client.environment.map { strdup($0.key + "=" + $0.value) } + [nil]
    defer { for p in args + env { free(p) } }
    try Task.checkCancellation()
    var input: Int32 = -1
    var output: Int32 = -1
    var diagnostics: Int32 = -1
    let pid = parley_pipes(
      Client.executable, folder.path, &args, &env, &input, &output, &diagnostics)
    guard pid > 0 else { throw Failure.provider }
    var ended = false
    defer {
      if input >= 0 { close(input) }
      close(output)
      close(diagnostics)
      if !ended {
        // Keep the leader unreaped during the grace period so its PID
        // cannot be reused for a different process group.
        kill(-pid, SIGTERM)
        usleep(200000)
        kill(-pid, SIGKILL)
        while waitpid(pid, nil, 0) < 0 && errno == EINTR {}
      }
    }
    let bytes = Array((text + "\n").utf8)
    var sent = 0
    var status: Int32 = 0
    var buffer = [UInt8](repeating: 0, count: 65536)
    var data = Data()
    var trust = TrustDiagnostic()
    var errors = [UInt8](repeating: 0, count: 8192)
    var errorBytes = 0
    let deadline = ContinuousClock.now.advanced(by: .seconds(1800))
    while true {
      try Task.checkCancellation()
      guard data.count <= 16 * 1024 * 1024, ContinuousClock.now < deadline else {
        throw Failure.limit
      }
      if input >= 0 {
        let n = bytes.withUnsafeBytes {
          Darwin.write(input, $0.baseAddress! + sent, bytes.count - sent)
        }
        let broken = n < 0 && errno == EPIPE
        if n > 0 {
          sent += n
        } else if !broken && errno != EAGAIN && errno != EINTR {
          throw Failure.provider
        }
        // Codex may refuse before reading stdin. Drain stderr and reap it.
        if sent == bytes.count || broken {
          close(input)
          input = -1
        }
      }
      let count = Darwin.read(diagnostics, &errors, errors.count)
      if count > 0 {
        errorBytes += count
        guard errorBytes <= 16 * 1024 * 1024 else { throw Failure.limit }
        if host == "codex" { trust.inspect(errors.prefix(count)) }
      }
      if count < 0 && errno != EAGAIN && errno != EINTR { throw Failure.response }
      let n = Darwin.read(output, &buffer, buffer.count)
      if n > 0 {
        data.append(buffer, count: n)
        continue
      }
      if n < 0 && errno != EAGAIN && errno != EINTR { throw Failure.response }
      if count > 0 { continue }
      if ended { break }
      let rc = waitpid(pid, &status, WNOHANG)
      if rc == pid {
        ended = true
        continue
      }
      if rc < 0 && errno != EINTR {
        ended = true
        throw Failure.provider
      }
      try await Task.sleep(for: .milliseconds(25))
    }
    // Darwin waitpid encodes a normal exit(1) as 1 << 8.
    if status == (1 << 8) && trust.refused { throw Failure.trust }
    guard status == 0, sent == bytes.count else { throw Failure.provider }
    return try result(data)
  }
}

struct Exchange: Identifiable {
  let id = UUID()
  let prompt: String
  var answer: String?
  var failure: Failure?
}
struct Dialogue {
  let question: Question
  var session: String?
  var turns = [Exchange]()
}

extension Store {
  func askQuestion(_ existing: Conversation? = nil) {
    guard let dir = existing?.folder ?? folder, existing?.running != true else { return }
    let q = existing?.simple?.question ?? Question(host: host, model: model)
    let prompt = existing?.draft ?? draft
    let resume = existing?.includeContext == true ? existing?.simple?.session : nil
    let context =
      resume == nil && existing?.includeContext == true
      ? existing?.simple?.turns.compactMap { turn in
        turn.answer.map { "Pytanie:\n\(turn.prompt)\nOdpowiedź:\n\($0)\n" }
      } ?? [] : []
    let payload =
      context.isEmpty ? prompt : context.joined(separator: "\n") + "\nKolejne pytanie:\n" + prompt
    guard Question.valid(prompt), Question.valid(payload), (try? q.arguments()) != nil else {
      error = "Sprawdź model i treść. Skróć pytanie lub wyłącz dołączanie rozmowy (limit 128 kB)."
      return
    }
    let note =
      resume != nil
      ? "Wznowisz sesję Pi z dotychczasową historią."
      : context.isEmpty
        ? "Wyślesz tylko bieżące pytanie."
        : "Ponownie wyślesz też wcześniejsze pytania i odpowiedzi (\(context.count))."
    ask(
      "Wysłać pytanie?",
      "\(q.label)\n\(dir.path)\n\(note) Program może czytać pliki, przekazać dane dostawcy i naliczyć opłaty. Nie nadajemy prawa zapisu. Pamięć Parley jest pominięta. Sprawdź zaufanie do narzędzi dostawcy.",
      "Wyślij"
    ) {
      guard self.version == "parley 0.17.0" else { throw Failure.cli }
      let chat = existing ?? Conversation(q.host.capitalized, dir, "")
      if existing == nil {
        chat.simple = Dialogue(question: q)
        self.conversations.append(chat)
        self.draft = ""
      }
      self.conversation = chat.id
      self.navigate(.chat)
      chat.running = true
      chat.draft = ""
      let index = chat.simple!.turns.count
      chat.simple!.turns.append(Exchange(prompt: prompt))
      chat.work = Task {
        defer {
          chat.running = false
          chat.work = nil
        }
        do {
          let result = try await q.run(payload, at: dir, resume: resume)
          try Task.checkCancellation()
          chat.simple!.session = result.session
          chat.simple!.turns[index].answer = result.text
        } catch {
          chat.simple!.turns[index].failure =
            Task.isCancelled ? .cancelled : (error as? Failure ?? .provider)
          chat.draft = prompt
        }
      }
    }
  }
}

struct QuestionPanel: View {
  var store: Store
  @Bindable var chat: Conversation
  var dialogue: Dialogue
  var body: some View {
    HStack {
      Label(dialogue.question.label, systemImage: "bubble.left.and.text.bubble.right")
      Spacer()
      Text(chat.folder.path).foregroundStyle(.secondary).lineLimit(1).truncationMode(.middle)
    }
    ScrollViewReader { reader in
      ScrollView {
        LazyVStack(alignment: .leading, spacing: 16) {
          ForEach(dialogue.turns) { turn in
            BodyText("Ty", turn.prompt).padding(14).frame(maxWidth: .infinity, alignment: .leading)
              .background(Color.ink.opacity(0.09), in: .rect(cornerRadius: 14))
            Card {
              if let answer = turn.answer {
                BodyText("Odpowiedź", answer)
                Button {
                  let board = NSPasteboard.general
                  board.clearContents()
                  if board.setString(answer, forType: .string) {
                    store.message = "Skopiowano odpowiedź do schowka."
                  }
                } label: {
                  Label("Kopiuj odpowiedź", systemImage: "doc.on.doc")
                }
              } else if let failure = turn.failure {
                Hint(failure.rawValue, "exclamationmark.triangle")
                if failure == .trust && turn.id == dialogue.turns.last?.id && !chat.running {
                  HStack {
                    let others = store.available.filter { $0.id != "codex" }
                    if !others.isEmpty {
                      Menu("Zmień prowadzącego") {
                        ForEach(others) { other in
                          Button(other.id.capitalized) { store.recover(chat, with: other.id) }
                        }
                      }.fixedSize()
                    }
                    Button("Rozmowa interaktywna z Codexem") { store.recover(chat, with: nil) }
                  }.disabled(store.busy)
                  Text("Przeniesiesz sam szkic do formularza. Nic nie zostanie wysłane.").font(
                    .callout
                  ).foregroundStyle(.secondary)
                }
              } else {
                ProgressView("Przygotowuję odpowiedź…").controlSize(.small)
              }
            }.id(turn.id)
          }
        }.padding(3)
      }.onChange(of: dialogue.turns.count, initial: true) {
        if let last = dialogue.turns.last { reader.scrollTo(last.id, anchor: .top) }
      }
    }
    if !chat.running {
      Editor(text: $chat.draft, prompt: "O co jeszcze chcesz zapytać?", height: 78)
      if !chat.draft.isEmpty && !Question.valid(chat.draft) { Hint(Question.inputHint) }
      HStack {
        if dialogue.turns.contains(where: { $0.answer != nil }) {
          Toggle(
            dialogue.session == nil
              ? "Dołącz wcześniejsze pytania i odpowiedzi" : "Wznów sesję Pi z historią",
            isOn: $chat.includeContext)
        }
        Spacer()
        Button("Zadaj pytanie") { store.askQuestion(chat) }.buttonStyle(Primary()).keyboardShortcut(
          .return, modifiers: .command
        ).disabled(!Question.valid(chat.draft) || store.busy)
      }
    }
    Hint("Ta rozmowa zniknie po jej zamknięciu. Dostawca może zachować własną historię.")
  }
}
