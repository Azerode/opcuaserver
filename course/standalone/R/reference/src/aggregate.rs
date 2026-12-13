//! R.4: an AggregateConfiguration on the wire. R.11: a test of your own.

use crate::codec::{DResult, Reader, Writer};

/// The AggregateConfiguration of OPC UA Part 13.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Config {
    pub use_server_defaults: bool,
    pub treat_uncertain_as_bad: bool,
    pub percent_bad: u8,
    pub percent_good: u8,
    pub sloped_extrapolation: bool,
}

impl Config {
    // R.4
    pub fn decode(r: &mut Reader) -> DResult<Config> {
        Ok(Config {
            use_server_defaults: r.bool()?,
            treat_uncertain_as_bad: r.bool()?,
            percent_bad: r.u8()?,
            percent_good: r.u8()?,
            sloped_extrapolation: r.bool()?,
        })
    }

    // R.4
    pub fn encode(&self, w: &mut Writer) {
        w.bool(self.use_server_defaults);
        w.bool(self.treat_uncertain_as_bad);
        w.u8(self.percent_bad);
        w.u8(self.percent_good);
        w.bool(self.sloped_extrapolation);
    }
}

/// Given: the Count and NumberOfTransitions aggregates of a series of
/// String values. `before` is the last value before the interval, the
/// starting point of the transitions; it is not counted.
pub fn count_and_transitions(before: Option<&str>, values: &[&str]) -> (usize, usize) {
    let count = values.len();
    let mut last = before;
    let mut transitions = 0;
    for v in values {
        if last.is_some_and(|l| l != *v) {
            transitions += 1;
        }
        last = Some(v);
    }
    (count, transitions)
}

// R.11
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_and_transitions_on_strings() {
        let values = ["on", "on", "off", "on"];
        assert_eq!(count_and_transitions(Some("off"), &values), (4, 3));
        assert_eq!(count_and_transitions(None, &values), (4, 2));
        assert_eq!(count_and_transitions(Some("off"), &[]), (0, 0));
    }
}
