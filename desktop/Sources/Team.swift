import SwiftUI

struct RoleDraft {
  var name = "", role = "", provider = "", model = "", effort = "", parent = ""
  var message: String? {
    guard Validation.id(name), !["all", "coordinator"].contains(name), Validation.model(provider),
      !role.isEmpty, Validation.message(role), model.isEmpty || Validation.model(model),
      effort.isEmpty || Validation.id(effort),
      parent.isEmpty || (Validation.id(parent) && parent != name)
    else { return nil }
    var text =
      "Dodaj w Parley rolę tylko do odczytu. Imię \(name), program \(provider), rola „\(role)”."
    if !parent.isEmpty { text += " Umieść pod opieką agenta \(parent)." }
    if !model.isEmpty { text += " Model \(model)." }
    if !effort.isEmpty { text += " Poziom wysiłku \(effort)." }
    return text + " Na razie bez zadania. Potwierdź skład i poczekaj."
  }
}

// MCP belongs to the interactive coordinator. This sheet only edits a draft.
struct TeamEditor: View {
  var store: Store
  @Binding var draft: String
  @Environment(\.dismiss) var dismiss
  @Local var profile = RoleDraft()
  @Local var action = "Dodaj rolę"
  @Local var instruction = ""
  @Local var limit = 2
  private let actions = [
    "Dodaj rolę", "Zleć pracę", "Wznów przerwaną turę", "Zatrzymaj agenta", "Usuń rolę",
    "Wczytaj szablon", "Zapisz szablon", "Ogranicz liczbę procesów", "Niezależna runda",
    "Porównaj gotowe opinie", "Wyślij wiadomość do zespołu",
  ]
  private var message: String? {
    let name = profile.name
    switch action {
    case "Dodaj rolę": return profile.message
    case "Ogranicz liczbę procesów":
      return "Ustaw w Parley limit równoległych procesów zespołu na \(limit)."
    case "Niezależna runda":
      return Validation.message(instruction)
        ? "Zleć panelowi Parley niezależną rundę bez wymiany odpowiedzi. Temat rundy to \(instruction)"
        : nil
    case "Porównaj gotowe opinie":
      return
        "Zleć konsultację panelu w Parley z wymianą gotowych raportów między uczestnikami. Porównaj różnice."
    default: break
    }
    guard Validation.id(name) else { return nil }
    switch action {
    case "Zleć pracę":
      return Validation.message(instruction)
        ? "Zleć w Parley agentowi \(name) następujące zadanie. \(instruction)" : nil
    case "Wznów przerwaną turę": return "Wznów w Parley oczekujące zadanie agenta \(name)."
    case "Zatrzymaj agenta": return "Zatrzymaj w Parley agenta \(name) i wyczyść jego kolejkę."
    case "Usuń rolę": return "Usuń z zespołu Parley rolę \(name) bez usuwania innych ról."
    case "Wczytaj szablon":
      return
        "Pokaż szablon Parley \(name) i po mojej zgodzie wczytaj jego role bez uruchamiania zadań."
    case "Zapisz szablon": return "Zapisz obecny skład jako szablon Parley \(name)."
    case "Wyślij wiadomość do zespołu":
      return Validation.message(instruction)
        ? "Wyślij przez Parley do zespołu \(name) w tym projekcie wiadomość o treści „\(instruction)”"
        : nil
    default: return nil
    }
  }
  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text("Praca z zespołem").font(.title2.bold())
      Picker("Co chcesz zrobić?", selection: $action) {
        ForEach(actions, id: \.self) { Text($0).tag($0) }
      }
      if action == "Ogranicz liczbę procesów" {
        Stepper("Liczba procesów  \(limit)", value: $limit, in: 1...100)
      } else if !["Niezależna runda", "Porównaj gotowe opinie"].contains(action) {
        TextField(
          action.contains("szablon")
            ? "Nazwa szablonu"
            : action.contains("wiadomość") ? "ID zespołu" : "Imię agenta bez spacji",
          text: $profile.name)
      }
      if action == "Dodaj rolę" {
        TextField("Rola, np. redaktorka", text: $profile.role)
        HStack {
          Picker("Dostawca", selection: $profile.provider) {
            Text("Wybierz").tag("")
            ForEach(store.providers.filter(\.installed)) { Text($0.id).tag($0.id) }
          }.onChange(of: profile.provider) {
            profile.model = ""
            profile.effort = ""
          }
          Models(store: store, host: profile.provider, value: $profile.model)
        }
        Picker("Wysiłek", selection: $profile.effort) {
          Text("Domyślny").tag("")
          ForEach(store.providers.first { $0.id == profile.provider }?.efforts ?? [], id: \.self) {
            Text($0).tag($0)
          }
        }
        TextField("Opiekun w zespole (opcjonalnie)", text: $profile.parent)
      }
      if ["Zleć pracę", "Niezależna runda", "Wyślij wiadomość do zespołu"].contains(action) {
        Editor(text: $instruction, prompt: "Treść")
      }
      if let message { BodyText("Propozycja wiadomości", message) }
      Hint(
        "Powstanie szkic. Po wysłaniu prowadzący może wykonać pracę, udostępnić dane innym dostawcom lub powtórzyć wcześniejsze działania. Przeczytaj treść i sprawdź wynik w zespole."
      )
      HStack {
        Button("Anuluj") { dismiss() }.keyboardShortcut(.cancelAction)
        Spacer()
        Button("Dodaj do szkicu") {
          if let message {
            draft += (draft.isEmpty ? "" : "\n") + message
            dismiss()
          }
        }.buttonStyle(Primary()).disabled(message == nil)
      }
    }.padding(24).frame(width: 530)
  }
}
