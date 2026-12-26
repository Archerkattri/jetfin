//! From the repo root, rustc --edition=2024 -O scripts/bench_focus_refresh.rs -o focus-bench.exe
//! Run ./focus-bench.exe normally and under CPU affinity (Windows: cmd /c start "" /b /wait /affinity 4 focus-bench.exe).
//! Times layout refresh through the current-ID snapshot, excluding egui and input processing.
#![allow(dead_code)]
#[path = "../crates/client-core/src/focus.rs"]
mod focus;
use focus::{FocusGraph, FocusId, FocusNode};
use std::{hint::black_box, time::Instant};

#[derive(Clone)]
struct Card {
    row: usize,
    id: FocusId,
    x: f32,
}

// Nonempty move_media_focus path at 4490648.
fn rebuild(graph: &mut FocusGraph, cards: &[Card]) -> bool {
    let previous = graph.current().cloned();
    let count = cards.iter().map(|c| c.row).max().unwrap_or(0) + 1;
    let mut rows = vec![Vec::new(); count];
    for c in cards {
        rows[c.row].push(FocusNode::new(c.id.clone(), c.x));
    }
    graph.set_rows(rows).unwrap();
    let current = black_box(graph.current().cloned());
    previous.is_some() && previous != current
}

fn refresh(graph: &mut FocusGraph, cards: &[Card]) -> bool {
    let removed = graph
        .refresh_layout(cards, |c| (c.row, &c.id, c.x))
        .unwrap();
    black_box(graph.current().cloned());
    removed
}

fn medians(cards: Vec<Card>, change: bool) -> [f64; 2] {
    let mut graph = FocusGraph::default();
    rebuild(&mut graph, &cards);
    let last = cards.len() - 1;
    assert!(graph.focus(&cards[last].id));
    let batch = (5_000 / cards.len()).max(1);
    let mut fixtures = [(graph.clone(), cards.clone()), (graph, cards)];
    let mut samples = [Vec::new(), Vec::new()];
    // Alternate order to reduce bias from changing system load.
    for round in 0..21 {
        for i in [round % 2, 1 - round % 2] {
            let (graph, cards) = &mut fixtures[i];
            let run = if i == 0 { rebuild } else { refresh };
            let start = Instant::now();
            for _ in 0..batch {
                if change {
                    cards[last].x = -cards[last].x;
                }
                assert!(!run(black_box(graph), black_box(cards)));
            }
            samples[i].push(start.elapsed().as_secs_f64() * 1e6 / batch as f64);
            assert_eq!(graph.current(), Some(&cards[last].id));
        }
        assert_eq!(fixtures[0].0, fixtures[1].0);
    }
    samples.map(|mut times| {
        times.sort_by(f64::total_cmp);
        times[10]
    })
}

fn main() {
    println!("available CPUs: {:?}", std::thread::available_parallelism());
    for n in [30, 50, 100, 1_000, 10_000, 50_000] {
        for change in [false, true] {
            let cards: Vec<_> = (0..n)
                .map(|i| Card {
                    row: i / 10,
                    id: FocusId::new(format!("catalog:{i:032x}")),
                    x: (i % 10) as f32 * 156.0 + 78.0,
                })
                .collect();
            let [before, after] = medians(cards, change);
            println!(
                "{n:5} changed={change} {before:.3} -> {after:.3} us ({:.1}x)",
                before / after
            );
        }
    }
}
