//! State shared by the GUI and the non-elevated test harness.
use frcm_core::{
    governance as gov,
    guard::transfer::{Candidate, Review},
    mcp::Proposal,
    upgrade,
};
use serde_json::Value;
#[derive(Default)]
pub(crate) struct Tools {
    pub proposal: Option<Proposal>,
    pub(super) generation: u64,
    pub(super) reply: Option<Box<Reply>>,
    pub(super) labels: Vec<String>,
    pub(super) samples: [(Option<gov::Observation>, Option<gov::Observation>); 3],
    pub(super) source: usize,
}
impl Tools {
    pub fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.reply = None;
        self.proposal = None;
        self.labels.clear();
    }
    pub fn receive(&mut self, r: Box<Reply>) {
        if r.generation == self.generation {
            self.reply = Some(r)
        }
    }
    pub fn clear_samples(&mut self) {
        self.samples = Default::default()
    }
    pub fn observe(&mut self, cmd: &str, cache: bool, labels: &[String]) {
        self.source = match cmd {
            "explorer" => 0,
            "arke_folder" => 1,
            _ => 2,
        };
        let (prior, current) = &mut self.samples[self.source];
        *prior = current.replace(gov::Observation::capture(cache, labels));
    }
}
pub(crate) struct Reply {
    pub(super) generation: u64,
    pub(super) answer: Answer,
}
impl Reply {
    pub fn refresh(&self) -> bool {
        matches!(self.answer, Answer::Applied)
    }
}
pub(super) enum Answer {
    Candidates(Vec<Candidate>),
    Review(Value, Box<Review>),
    Applied,
    Saved(String),
    Ready(upgrade::Readiness),
}
pub(super) fn labels(s: &str) -> Option<Vec<String>> {
    if s.len() > 64 * 1024 {
        return None;
    }
    let v = s
        .lines()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect::<Vec<_>>();
    ((1..=64).contains(&v.len()) && v.iter().all(|x| x.chars().count() <= 256)).then_some(v)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn match_paste_and_sample_scope_are_bounded() {
        assert!(labels(&"a\n".repeat(65)).is_none());
        assert!(labels(&"汉".repeat(257)).is_none());
        assert_eq!(
            labels(&slint::SharedString::from("  a \r\n\n 中 ")).unwrap(),
            ["a", "中"]
        );
        let mut s = Tools::default();
        s.observe("arke_folder", true, &["a".into()]);
        s.observe("arke_all", true, &["b".into()]);
        s.observe("explorer", false, &["c".into()]);
        s.observe("arke_folder", true, &["d".into()]);
        assert!(s.samples[1].0.as_ref().unwrap().labels.contains("a"));
        assert!(s.samples[2].0.is_none());
        assert!(s.samples[0].1.as_ref().unwrap().labels.contains("c"));
        s.reset();
        s.receive(Box::new(Reply {
            generation: 0,
            answer: Answer::Applied,
        }));
        assert!(s.reply.is_none());
    }
}
