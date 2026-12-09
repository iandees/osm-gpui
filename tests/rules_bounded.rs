//! A bounded harness for the validator rule parser: a counting allocator
//! and a watchdog abort the process when live heap passes 400 MB or a run
//! takes over 10 seconds, so a runaway rule file can never take the machine
//! down. The tests are ignored (they read files named by the environment):
//!
//! `RULES_FILE=/path/x.mapcss [RULE_BLOCKS=3..5] [MODE=parse|selftest] cargo test --release --test rules_bounded -- --ignored --nocapture`
//!
//! `RULES_DIR=/dir` parses and self-tests every `*.mapcss` in it and prints
//! per-file counts, time and peak heap.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(now, Ordering::Relaxed);
        System.alloc(layout)
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            let now = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                + (new_size - layout.size());
            PEAK.fetch_max(now, Ordering::Relaxed);
        } else {
            LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        System.realloc(ptr, layout, new_size)
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

const HEAP_LIMIT: usize = 400 * 1024 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(10);

/// Abort the process if the heap or the clock goes over its limit.
fn watchdog() {
    let start = Instant::now();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_millis(5));
        if LIVE.load(Ordering::Relaxed) > HEAP_LIMIT {
            eprintln!("WATCHDOG: heap over {} MB, aborting", HEAP_LIMIT >> 20);
            std::process::exit(97);
        }
        if start.elapsed() > TIME_LIMIT {
            eprintln!("WATCHDOG: over {TIME_LIMIT:?}, aborting");
            std::process::exit(98);
        }
    });
}

/// The text split into top-level blocks (each ends at a line that is just
/// `}`), so a file can be bisected.
fn blocks(text: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    for line in text.split_inclusive('\n') {
        out.last_mut().unwrap().push_str(line);
        if line.trim_end() == "}" {
            out.push(String::new());
        }
    }
    out
}

fn report(name: &str, text: &str, selftest: bool) {
    let t = Instant::now();
    let before = PEAK.load(Ordering::Relaxed);
    let set = osm_gpui::validator::rules::parse(name, text);
    let parsed = t.elapsed();
    let (mut ok, mut total) = (0, 0);
    if selftest {
        let results = set.self_test();
        total = results.len();
        ok = results.iter().filter(|r| r.passed).count();
        for r in results.iter().filter(|r| !r.passed) {
            eprintln!(
                "    FAILED line {}: {} {:?}",
                r.line,
                if r.expect_match { "match" } else { "no match" },
                r.description
            );
        }
    }
    eprintln!(
        "{name}: {} rules kept, {} skipped, self-tests {ok}/{total}; parse {parsed:?}, all {:?}, peak heap {} KB (was {} KB)",
        set.rule_count(),
        set.skipped.len(),
        t.elapsed(),
        PEAK.load(Ordering::Relaxed) >> 10,
        before >> 10,
    );
    for s in set.skipped.iter().take(40) {
        eprintln!("    line {}: {}", s.line, s.reason);
    }
}

#[test]
#[ignore]
fn one_file() {
    let Ok(path) = std::env::var("RULES_FILE") else {
        return;
    };
    watchdog();
    let text = std::fs::read_to_string(&path).unwrap();
    let text = match std::env::var("RULE_BLOCKS") {
        Ok(range) => {
            let (a, b) = range.split_once("..").unwrap();
            let all = blocks(&text);
            let (a, b) = (a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap());
            all[a.min(all.len())..b.min(all.len())].concat()
        }
        Err(_) => text,
    };
    let selftest = std::env::var("MODE").is_ok_and(|m| m == "selftest");
    report(&path, &text, selftest);
}

#[test]
#[ignore]
fn all_files() {
    let Ok(dir) = std::env::var("RULES_DIR") else {
        return;
    };
    watchdog();
    // `RULES_DIR` may name several directories, separated by `:`.
    let mut paths: Vec<_> = dir
        .split(':')
        .flat_map(|d| std::fs::read_dir(d).unwrap())
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "mapcss"))
        .collect();
    paths.sort();
    let start = Instant::now();
    for p in &paths {
        let text = std::fs::read_to_string(p).unwrap();
        report(&p.file_name().unwrap().to_string_lossy(), &text, true);
    }
    eprintln!(
        "ALL: {} files in {:?}, peak heap {} KB",
        paths.len(),
        start.elapsed(),
        PEAK.load(Ordering::Relaxed) >> 10
    );
}
