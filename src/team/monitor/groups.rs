//! Agent groups as set by the manager, never guessed. Both monitors and --once
//! share this order, the counters and the way a selection survives a refresh.
use std::ops::Range;

pub(super) const OTHER: &str = "Pozostali";

pub(super) struct Node<'a> {
    pub name: &'a str,
    pub parent: Option<&'a str>,
    pub group: Option<&'a str>,
}

/// A run of consecutive agents after `arrange`.
pub(super) struct Group {
    pub name: String,
    pub len: usize,
}

pub(super) struct Place {
    index: usize,
    pub indent: String,
    pub last: bool,
}

// The same rule as for writing: 1 to 64 characters in one line, nothing that
// controls the terminal or the text direction.
fn valid(name: &str) -> bool {
    let unsafe_char = |c: char| {
        c.is_control()
            || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}')
    };
    (1..=64).contains(&name.chars().count()) && !name.contains(unsafe_char)
}

/// Group the root agents in order of first appearance, each with its whole
/// subtree. None when no root has a group: such a team keeps its plain tree.
pub(super) fn arrange(nodes: &[Node]) -> Option<(Vec<Group>, Vec<Place>)> {
    let n = nodes.len();
    // Several servers of one session may repeat a name. The closest preceding
    // agent is the parent in a published tree, a saved team can use any order.
    let mut parents: Vec<_> = (0..n)
        .map(|i| {
            let parent = nodes[i].parent?;
            (0..i)
                .rev()
                .chain(i + 1..n)
                .find(|&k| nodes[k].name == parent)
        })
        .collect();
    // A damaged file can contain a cycle. Every agent must still be listed once.
    for i in 0..n {
        let mut at = i;
        for _ in 0..n {
            at = parents[at].unwrap_or(at);
        }
        if parents[at].is_some() {
            parents[i] = None;
        }
    }
    let mut named = false;
    let mut found: Vec<(String, Vec<usize>)> = vec![];
    let mut rest = vec![];
    for i in (0..n).filter(|&i| parents[i].is_none()) {
        let name = nodes[i].group.map(str::trim);
        let Some(name) = name.filter(|g| !g.is_empty()) else {
            rest.push(i);
            continue;
        };
        // Only a damaged file or a foreign server can break the rule.
        let name = if valid(name) { name } else { "—" };
        named = true;
        if name == OTHER {
            rest.push(i);
        } else if let Some((_, roots)) = found.iter_mut().find(|(g, _)| *g == name) {
            roots.push(i);
        } else {
            found.push((name.into(), vec![i]));
        }
    }
    if !named {
        return None;
    }
    if !rest.is_empty() {
        found.push((OTHER.into(), rest));
    }
    let mut places = vec![];
    let mut groups = vec![];
    for (name, roots) in found {
        let start = places.len();
        walk(&parents, &roots, "", &mut places);
        groups.push(Group {
            name,
            len: places.len() - start,
        });
    }
    Some((groups, places))
}

fn walk(parents: &[Option<usize>], siblings: &[usize], indent: &str, places: &mut Vec<Place>) {
    for (k, &index) in siblings.iter().enumerate() {
        let last = k + 1 == siblings.len();
        places.push(Place {
            index,
            indent: indent.into(),
            last,
        });
        let children: Vec<_> = (0..parents.len())
            .filter(|&i| parents[i] == Some(index))
            .collect();
        let indent = format!("{indent}{}", if last { "  " } else { "│ " });
        walk(parents, &children, &indent, places);
    }
}

pub(super) fn reorder<T>(items: &mut Vec<T>, places: &[Place]) {
    let mut old: Vec<_> = items.drain(..).map(Some).collect();
    items.extend(places.iter().filter_map(|p| old[p.index].take()));
}

pub(super) fn range(groups: &[Group], g: usize) -> Range<usize> {
    let start = groups[..g].iter().map(|g| g.len).sum();
    start..start + groups[g].len
}

/// The group that lists the agent, not necessarily the one in its profile.
pub(super) fn of(groups: &[Group], agent: usize) -> Option<&str> {
    (0..groups.len())
        .find(|&g| range(groups, g).contains(&agent))
        .map(|g| groups[g].name.as_str())
}

/// A row that can be selected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Spot {
    /// The second value is false for a folded group.
    Group(usize, bool),
    Agent(usize),
}

/// Agents after the last group, like the coordinator, are always listed.
pub(super) fn spots(groups: &[Group], agents: usize, open: impl Fn(&str) -> bool) -> Vec<Spot> {
    let mut spots = vec![];
    let mut end = 0;
    for (g, group) in groups.iter().enumerate() {
        let open = open(&group.name);
        spots.push(Spot::Group(g, open));
        if open {
            spots.extend((end..end + group.len).map(Spot::Agent));
        }
        end += group.len;
    }
    spots.extend((end..agents).map(Spot::Agent));
    spots
}

/// Identity of a selectable row across refreshes. A group heading has no agent.
pub(super) struct Mark<S, A> {
    pub scope: S,
    pub group: Option<String>,
    pub agent: Option<A>,
}

impl<S: PartialEq, A: PartialEq> Mark<S, A> {
    // An agent stays the same after moving to another group.
    pub fn same(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.agent == other.agent
            && (self.agent.is_some() || self.group == other.group)
    }
}

/// The new position of a selection. `all` lists also the agents of folded groups.
pub(super) fn follow<S: PartialEq, A: PartialEq>(
    old: &[Mark<S, A>],
    selected: usize,
    new: &[Mark<S, A>],
    all: &[Mark<S, A>],
) -> usize {
    let find = |m: &Mark<S, A>| new.iter().position(|n| n.same(m));
    let Some(was) = old.get(selected) else {
        return 0;
    };
    if let Some(i) = find(was) {
        return i;
    }
    if was.agent.is_some()
        && let Some(now) = all.iter().find(|m| m.same(was))
    {
        let heading =
            |n: &Mark<S, A>| n.agent.is_none() && n.scope == now.scope && n.group == now.group;
        return new.iter().position(heading).unwrap_or_default();
    }
    // It is gone. Prefer a neighbour from the same group.
    let near = || {
        old[selected + 1..]
            .iter()
            .chain(old[..selected].iter().rev())
    };
    near()
        .filter(|m| m.scope == was.scope && m.group == was.group)
        .chain(near())
        .find_map(find)
        .unwrap_or(selected.min(new.len().saturating_sub(1)))
}

/// In order of importance. Every agent counts at most once.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Kind {
    Question,
    Error,
    Running,
    Waiting,
    Done,
    Idle,
    Stopped,
}

const KINDS: [(&str, &str); 7] = [
    ("?", "pytania"),
    ("!", "błędy"),
    ("●", "w toku"),
    ("◷", "czeka"),
    ("✓", "gotowe"),
    ("○", "wolne"),
    ("■", "zatrzymane"),
];

/// Without a live server nobody can confirm that work goes on.
pub(super) fn kind(status: &str, asks: bool, choice: bool, live: bool) -> Option<Kind> {
    Some(match status {
        _ if asks => Kind::Question,
        "failed" | "timeout" => Kind::Error,
        "running" | "waiting" | "queued" if !live => return None,
        "running" => Kind::Running,
        "waiting" | "queued" | "paused" => Kind::Waiting,
        // The row of the agent asks for the choice in these states.
        "idle" | "done" | "stopped" if choice => Kind::Waiting,
        "idle" => Kind::Idle,
        "done" => Kind::Done,
        "stopped" | "interrupted" => Kind::Stopped,
        _ => return None,
    })
}

#[derive(Default)]
pub(super) struct Counts {
    pub total: usize,
    kinds: [usize; 7],
}

impl Counts {
    pub fn of(agents: impl Iterator<Item = Option<Kind>>) -> Self {
        let mut counts = Self::default();
        for kind in agents {
            counts.total += 1;
            if let Some(kind) = kind {
                counts.kinds[kind as usize] += 1;
            }
        }
        counts
    }

    /// Position in `Kind`, symbol, word and number of each state in use.
    pub fn each(&self) -> impl Iterator<Item = (usize, &'static str, &'static str, usize)> {
        let used = self.kinds.into_iter().enumerate().filter(|(_, n)| *n > 0);
        used.map(|(i, n)| (i, KINDS[i].0, KINDS[i].1, n))
    }

    pub fn text(&self) -> String {
        let mut text = self.total.to_string();
        for (_, _, word, n) in self.each() {
            text.push_str(&format!(" · {word} {n}"));
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node<'a>(name: &'a str, parent: &'a str, group: &'a str) -> Node<'a> {
        Node {
            name,
            parent: Some(parent).filter(|s| !s.is_empty()),
            group: Some(group).filter(|s| !s.is_empty()),
        }
    }

    fn layout(nodes: &[Node]) -> Vec<(String, Vec<String>)> {
        let (groups, places) = arrange(nodes).unwrap();
        let mut names: Vec<_> = nodes.iter().map(|n| n.name.to_owned()).collect();
        reorder(&mut names, &places);
        assert_eq!(names.len(), nodes.len());
        (0..groups.len())
            .map(|g| (groups[g].name.clone(), names[range(&groups, g)].to_vec()))
            .collect()
    }

    #[test]
    fn roots_are_grouped_in_order_and_children_stay_with_their_parent() {
        let nodes = [
            node("a", "", ""),
            node("b", "", "testy"),
            // A saved team can list a child first and give it another group.
            node("c", "d", "testy"),
            node("d", "", " recenzenci "),
            node("e", "", "testy"),
            node("f", "", "Testy"),
            node("g", "", "Pozostali"),
            node("h", "gone", "   "),
        ];
        let expected = [
            ("testy", vec!["b", "e"]),
            ("recenzenci", vec!["d", "c"]),
            ("Testy", vec!["f"]),
            ("Pozostali", vec!["a", "g", "h"]),
        ];
        for ((name, agents), (group, names)) in layout(&nodes).iter().zip(&expected) {
            assert_eq!((name.as_str(), agents.len()), (*group, names.len()));
            assert_eq!(agents, names);
        }
        let (_, places) = arrange(&nodes).unwrap();
        let shape: Vec<_> = places.iter().map(|p| (p.indent.as_str(), p.last)).collect();
        assert_eq!(
            shape[..4],
            [("", false), ("", true), ("", true), ("  ", true)]
        );
    }

    #[test]
    fn names_follow_the_contract_and_not_the_narrower_rule_for_roles() {
        let long = "ż".repeat(64);
        for name in ["api/web", "a..b", "C++ & \"UI\" @ 50%", "测试", &long] {
            assert_eq!(layout(&[node("a", "", name)])[0].0, name);
        }
        let too_long = "x".repeat(65);
        for name in ["a\nb", "a\u{1b}[2Jb", "a\u{202e}b", "a\u{2028}b", &too_long] {
            assert_eq!(layout(&[node("a", "", name)])[0].0, "—");
        }
    }

    #[test]
    fn no_groups_keep_the_plain_tree_and_cycles_lose_nobody() {
        assert!(arrange(&[]).is_none());
        assert!(arrange(&[node("a", "", ""), node("b", "a", "testy")]).is_none());
        let nodes = [
            node("a", "b", "x"),
            node("b", "a", "x"),
            node("c", "c", "x"),
            node("d", "a", ""),
        ];
        let all: usize = layout(&nodes).iter().map(|(_, names)| names.len()).sum();
        assert_eq!(all, 4);
    }

    #[test]
    fn selection_follows_the_agent_then_its_group_then_a_neighbour() {
        let mark = |group: &str, agent: &str| Mark {
            scope: 1,
            group: Some(group.to_owned()),
            agent: Some(agent.to_owned()).filter(|s| !s.is_empty()),
        };
        let old = [
            mark("x", ""),
            mark("x", "a"),
            mark("x", "b"),
            mark("y", ""),
            mark("y", "c"),
        ];
        let moved = [mark("x", ""), mark("x", "a"), mark("y", ""), mark("y", "b")];
        assert_eq!(follow(&old, 2, &moved, &moved), 3);
        // Moved to a folded group.
        assert_eq!(follow(&old, 2, &moved[..3], &moved), 2);
        // Gone: the previous agent of the group, not the next heading.
        let gone = [mark("x", ""), mark("x", "a"), mark("y", ""), mark("y", "c")];
        assert_eq!(follow(&old, 2, &gone, &gone), 1);
        let only = [mark("y", ""), mark("y", "c")];
        assert_eq!(follow(&old, 2, &only, &only), 0);
        assert_eq!(follow(&old, 4, &moved[..2], &moved[..2]), 1);
        assert_eq!(follow(&old, 4, &[], &[]), 0);
    }

    #[test]
    fn each_agent_counts_once_and_a_question_precedes_done() {
        let counts = Counts::of(
            [
                kind("done", true, false, true),
                kind("done", false, false, true),
                kind("timeout", false, false, true),
                kind("idle", false, true, true),
                kind("done", false, true, true),
                kind("stopped", false, true, false),
                kind("running", false, false, true),
                kind("running", false, false, false),
                kind("CANARY", false, false, true),
            ]
            .into_iter(),
        );
        assert_eq!(
            counts.text(),
            "9 · pytania 1 · błędy 1 · w toku 1 · czeka 3 · gotowe 1"
        );
    }
}
