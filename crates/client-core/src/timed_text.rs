//! Bounded subtitle index and opt-in, time-based story decisions for one video.
use std::time::Duration;

#[derive(Debug)]
pub struct Cue {
    pub start: Duration,
    pub end: Duration,
    pub text: String,
    folded: String,
}

#[derive(Default, Debug)]
pub struct Transcript {
    cues: Vec<Cue>,
    query: String,
    visible: Vec<usize>,
}

fn timestamp(raw: &str) -> Option<Duration> {
    let (clock, ms) = raw.split_once([',', '.'])?;
    let mut parts = clock.rsplit(':');
    let s = parts.next()?.parse::<u64>().ok()?;
    let m = parts.next()?.parse::<u64>().ok()?;
    let h = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some()
        || s >= 60
        || m >= 60
        || h >= 100
        || ms.len() != 3
        || !ms.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    Some(Duration::from_millis(
        ((h * 60 + m) * 60 + s) * 1000 + ms.parse::<u64>().ok()?,
    ))
}

fn fold(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

impl Transcript {
    /// Accept SRT or WebVTT (including timestamp settings). No markup is rendered.
    pub fn parse(bytes: &[u8]) -> Self {
        if bytes.len() > 8 * 1024 * 1024 {
            return Self::default();
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return Self::default();
        };
        let mut cues = Vec::new();
        let mut lines = text.trim_start_matches('\u{feff}').lines();
        while let Some(line) = lines.next() {
            let Some((start, end)) = line.split_once("-->") else {
                continue;
            };
            let (Some(start), Some(end)) = (
                timestamp(start.trim()),
                end.split_whitespace().next().and_then(timestamp),
            ) else {
                continue;
            };
            if end <= start {
                continue;
            }
            let mut body = String::new();
            for part in lines.by_ref().take_while(|s| !s.trim().is_empty()) {
                if body.len() + part.len() > 4095 {
                    continue;
                }
                if !body.is_empty() {
                    body.push('\n')
                }
                let mut tag = false;
                for ch in part.trim().chars() {
                    match ch {
                        '<' => tag = true,
                        '>' if tag => tag = false,
                        _ if !tag => body.push(ch),
                        _ => {}
                    }
                }
            }
            if body.trim().is_empty() {
                continue;
            }
            let text = body
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&amp;", "&");
            cues.push(Cue {
                start,
                end,
                folded: fold(&text),
                text,
            });
            if cues.len() >= 30_000 {
                break;
            }
        }
        cues.sort_by_key(|cue| cue.start);
        Self {
            cues,
            ..Self::default()
        }
    }

    /// Results belong to this track. An empty query uses the original order
    /// directly, without building a second list of every cue.
    pub fn filter(&mut self, query: &str) {
        let query = fold(query);
        if query == self.query {
            return;
        }
        if query.is_empty() {
            self.visible.clear();
        } else if !self.query.is_empty() && query.contains(&self.query) {
            // Every match for the longer phrase also matched the previous one.
            self.visible
                .retain(|&i| self.cues[i].folded.contains(&query));
        } else {
            self.visible.clear();
            self.visible.extend(
                self.cues
                    .iter()
                    .enumerate()
                    .filter_map(|(i, cue)| cue.folded.contains(&query).then_some(i)),
            );
        }
        self.query = query;
    }

    pub fn is_empty(&self) -> bool {
        self.cues.is_empty()
    }

    pub fn result_count(&self) -> usize {
        if self.query.is_empty() {
            self.cues.len()
        } else {
            self.visible.len()
        }
    }

    pub fn result(&self, row: usize) -> Option<&Cue> {
        let index = if self.query.is_empty() {
            row
        } else {
            *self.visible.get(row)?
        };
        self.cues.get(index)
    }

    /// A story track must consist entirely of valid, non-overlapping instructions.
    /// A normal dialogue track cannot accidentally opt a viewer into jumps.
    pub fn story(&self, duration: Duration) -> Option<Story> {
        if self.cues.is_empty() || self.cues.len() > 512 {
            return None;
        }
        let mut steps = Vec::new();
        let mut last = Duration::ZERO;
        for cue in &self.cues {
            if cue.start < last || cue.end > duration {
                return None;
            }
            last = cue.end;
            let mut lines = cue.text.lines();
            let prompt = lines.next()?.strip_prefix("[choice] ")?.trim();
            if prompt.is_empty() || prompt.len() > 200 {
                return None;
            }
            let mut options = Vec::new();
            for line in lines {
                let (label, target) = line.rsplit_once("=>")?;
                let label = label.trim();
                let target = timestamp(target.trim())?;
                if label.is_empty()
                    || label.len() > 96
                    || target >= duration
                    || target < cue.end
                    || options.len() >= 4
                {
                    return None;
                }
                options.push((label.to_owned(), target));
            }
            if options.is_empty() {
                return None;
            }
            steps.push(Step {
                start: cue.start,
                end: cue.end,
                prompt: prompt.to_owned(),
                options,
            });
        }
        Some(Story {
            steps,
            pending: None,
            last: None,
            waiting_for_seek: None,
        })
    }
}

#[derive(Debug)]
pub struct Step {
    pub start: Duration,
    pub end: Duration,
    pub prompt: String,
    pub options: Vec<(String, Duration)>,
}

#[derive(Debug)]
pub struct Story {
    steps: Vec<Step>,
    pending: Option<usize>,
    last: Option<Duration>,
    waiting_for_seek: Option<Duration>,
}

impl Story {
    pub fn current(&self) -> Option<&Step> {
        self.steps.get(self.pending?)
    }
    pub fn choose(&mut self, index: usize) -> Option<Duration> {
        let target = self.current()?.options.get(index)?.1;
        self.pending = None;
        self.waiting_for_seek = Some(target);
        Some(target)
    }
    /// Use media time, so pausing also pauses the countdown. Scrubbing past a
    /// prompt never forces the default route. Ignore stale frames after a seek.
    pub fn advance(&mut self, position: Duration) -> Option<Duration> {
        let previous = self.last.replace(position);
        if let Some(target) = self.waiting_for_seek {
            if position < target
                && previous.is_some_and(|p| position >= p && position - p < Duration::from_secs(2))
            {
                return None;
            }
            self.waiting_for_seek = None;
        }
        if let Some(step) = self.current()
            && position >= step.end
            && position - step.end < Duration::from_secs(1)
        {
            return self.choose(0);
        }
        let index = self.steps.partition_point(|step| step.end <= position);
        self.pending = self
            .steps
            .get(index)
            .filter(|step| position >= step.start)
            .map(|_| index);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const MAP: &str = "1\n00:00:05,000 --> 00:00:10,000\n[choice] Which door?\nLeft => 00:00:20.000\nRight => 00:00:30.000\n";
    #[test]
    fn vtt_and_srt_find_multiline_dialogue() {
        let mut t=Transcript::parse("\u{feff}WEBVTT\r\n\r\n00:01.250 --> 00:03.000 align:start\r\n<i>Café</i>\r\ntoday\r\n\r\n1\n00:00:08,000 --> 00:00:10,000\nLater".as_bytes());
        t.filter("CAFÉ today");
        assert_eq!(t.result_count(), 1);
        assert_eq!(t.result(0).unwrap().start, Duration::from_millis(1250));
        t.filter("later");
        assert_eq!(t.result_count(), 1);
        assert_eq!(t.result(0).unwrap().text, "Later");
        assert!(t.story(Duration::from_secs(60)).is_none());
    }
    #[test]
    fn every_query_edit_matches_a_fresh_scan_in_timeline_order() {
        let edits = [
            "", "   ", "a", "a b", "A  B", "ab", "café", "CAFÉ", "b", "no match", "ß", "猫",
        ];
        let mut t = Transcript::parse("00:02.000 --> 00:03.000\nA b café\n\n00:00.000 --> 00:01.000\nAb ß\n\n00:01.000 --> 00:02.000\n猫 a b".as_bytes());
        for first in edits {
            for second in edits {
                for third in edits {
                    for query in [first, second, third] {
                        t.filter(query);
                        let full: Vec<_> = t
                            .cues
                            .iter()
                            .filter(|c| c.folded.contains(&fold(query)))
                            .map(|c| c.start)
                            .collect();
                        let actual: Vec<_> = (0..t.result_count())
                            .map(|i| t.result(i).unwrap().start)
                            .collect();
                        assert_eq!(actual, full, "{first:?} -> {second:?} -> {third:?}");
                        assert!(t.result(t.result_count()).is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn stories_offer_timed_choices_and_default_once() {
        let mut s = Transcript::parse(MAP.as_bytes())
            .story(Duration::from_secs(60))
            .unwrap();
        let sec = Duration::from_secs;
        assert_eq!(s.advance(sec(5)), None);
        assert_eq!(s.current().unwrap().options.len(), 2);
        assert_eq!(s.choose(1), Some(sec(30)));
        assert_eq!(s.advance(sec(6)), None);
        assert!(s.current().is_none());
        s.advance(sec(30));
        s.advance(sec(9));
        assert_eq!(s.advance(sec(10)), Some(sec(20)));
        assert_eq!(s.advance(sec(10)), None);
        s.advance(sec(20));
        s.advance(sec(7));
        assert_eq!(s.advance(sec(40)), None);
        assert!(s.current().is_none());
    }
    #[test]
    fn rejects_out_of_bounds_cycles_and_overlaps() {
        for map in [
            MAP.repeat(2),
            MAP.replace("20.000", "06.000"),
            MAP.replace("20.000", "59.000"),
        ] {
            assert!(
                Transcript::parse(map.as_bytes())
                    .story(Duration::from_secs(50))
                    .is_none()
            )
        }
    }
}
