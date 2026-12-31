//! Micro-benchmarks for the time crate's hot paths.
//!
//! Run with `cargo bench -p time`. The bench profile inherits the workspace's
//! release settings, so the numbers match what ships rather than a default
//! `opt-level = 3` build. Allocation counts come from a global counting allocator:
//! `Display` and parsing are expected to stay at zero, and `to_rfc3339()` to
//! allocate exactly the one result `String`.

use std::alloc::{GlobalAlloc, Layout, System};
use std::fmt::Write as _;
use std::hint::black_box;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use time::{Month, Offset, OffsetDateTime, UtcDateTime};

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static REALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        REALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const SAMPLES: usize = 4096;

fn bench<F: FnMut(usize)>(name: &str, iterations: usize, mut body: F) {
    for index in 0..iterations / 10 {
        body(index);
    }
    let start = Instant::now();
    for index in 0..iterations {
        body(index);
    }
    let per_op = start.elapsed().as_nanos() as f64 / iterations as f64;
    println!("{name:<47} {per_op:>8.1} ns/op");
}

fn alloc_bench<F: FnMut(usize)>(name: &str, iterations: usize, mut body: F) {
    for index in 0..iterations / 10 {
        body(index);
    }
    let allocs_before = ALLOCS.load(Ordering::Relaxed);
    let reallocs_before = REALLOCS.load(Ordering::Relaxed);
    let start = Instant::now();
    for index in 0..iterations {
        body(index);
    }
    let elapsed = start.elapsed();
    let allocs = ALLOCS.load(Ordering::Relaxed) - allocs_before;
    let reallocs = REALLOCS.load(Ordering::Relaxed) - reallocs_before;
    println!(
        "{name:<47} {:>8.1} ns/op  {:>5.2} allocs + {:>5.2} reallocs",
        elapsed.as_nanos() as f64 / iterations as f64,
        allocs as f64 / iterations as f64,
        reallocs as f64 / iterations as f64,
    );
}

fn main() {
    println!(
        "sizes: UtcDateTime={} OffsetDateTime={} Option<UtcDateTime>={} Option<OffsetDateTime>={} Offset={} Date={}",
        std::mem::size_of::<UtcDateTime>(),
        std::mem::size_of::<OffsetDateTime>(),
        std::mem::size_of::<Option<UtcDateTime>>(),
        std::mem::size_of::<Option<OffsetDateTime>>(),
        std::mem::size_of::<Offset>(),
        std::mem::size_of::<time::Date>(),
    );

    let base = UtcDateTime::new(2025, Month::June, 15, 14, 30, 45).unwrap();
    let utc: Vec<UtcDateTime> = (0..SAMPLES)
        .map(|index| base.add_seconds(index as u64 * 86_433 + 17).unwrap())
        .collect();
    let plus_eight: Offset = Offset::from_seconds(8 * 3600).unwrap();
    let local: Vec<OffsetDateTime> = utc
        .iter()
        .map(|instant| OffsetDateTime::from_utc(*instant, plus_eight).unwrap())
        .collect();

    println!("\n-- calendar --");
    let iterations = 2_000_000;
    bench("UtcDateTime::ymd()", iterations, |index| {
        black_box(black_box(utc[index % SAMPLES]).ymd());
    });
    bench("UtcDateTime::year()+month()+day()", iterations, |index| {
        let instant = black_box(utc[index % SAMPLES]);
        black_box((instant.year(), instant.month(), instant.day()));
    });
    bench("UtcDateTime::ymd_hms()", iterations, |index| {
        black_box(black_box(utc[index % SAMPLES]).ymd_hms());
    });
    bench("UtcDateTime::new (varying date)", iterations, |index| {
        let day = (index % 28 + 1) as u8;
        let hour = (index % 24) as u8;
        let minute = (index % 60) as u8;
        let second = ((index / 60) % 60) as u8;
        black_box(UtcDateTime::new(2025, Month::June, day, hour, minute, second).unwrap());
    });
    bench("OffsetDateTime::cmp", iterations, |index| {
        let a = black_box(local[index % SAMPLES]);
        let b = black_box(local[(index + 1) % SAMPLES]);
        black_box(a.cmp(&b));
    });

    println!("\n-- formatting --");
    let iterations = 500_000;
    alloc_bench("UtcDateTime::to_rfc3339()", iterations, |index| {
        black_box(black_box(utc[index % SAMPLES]).to_rfc3339());
    });
    alloc_bench("OffsetDateTime::to_rfc3339()", iterations, |index| {
        black_box(black_box(local[index % SAMPLES]).to_rfc3339());
    });
    let mut buffer = String::with_capacity(64);
    alloc_bench(
        "Display UtcDateTime into reused String",
        iterations,
        |index| {
            buffer.clear();
            write!(&mut buffer, "{}", black_box(utc[index % SAMPLES])).unwrap();
            black_box(buffer.len());
        },
    );
    alloc_bench(
        "Display OffsetDateTime into reused String",
        iterations,
        |index| {
            buffer.clear();
            write!(&mut buffer, "{}", black_box(local[index % SAMPLES])).unwrap();
            black_box(buffer.len());
        },
    );
    alloc_bench("UtcDateTime::to_string()", iterations, |index| {
        black_box(black_box(utc[index % SAMPLES]).to_string());
    });
    let offset_samples = [
        "+08:00", "-05:00", "+05:30", "-09:30", "+00:00", "+14:00", "-12:00", "+05:45",
    ];
    alloc_bench("Offset display into reused String", iterations, |_| {
        let offset = Offset::from_seconds(8 * 3600).unwrap();
        buffer.clear();
        write!(&mut buffer, "{}", black_box(offset)).unwrap();
        black_box(buffer.len());
    });
    let offsets: Vec<Offset> = offset_samples
        .iter()
        .map(|text| Offset::from_str(text).unwrap())
        .collect();

    println!("\n-- offset parsing --");
    alloc_bench("Offset::from_str (+HH:MM, varying)", iterations, |index| {
        let text = black_box(offset_samples[index % offset_samples.len()]);
        black_box(Offset::from_str(text).unwrap());
    });
    alloc_bench("Offset::from_str (+03:07:33)", iterations, |_| {
        black_box(Offset::from_str(black_box("+03:07:33")).unwrap());
    });

    println!("\n-- offset cache (cached hit) --");
    let _ = Offset::local_offset();
    let iterations = 1_000_000;
    bench("Offset::local_offset", iterations, |_| {
        black_box(Offset::local_offset());
    });
    bench("OffsetDateTime::now_local", iterations, |_| {
        let _ = black_box(OffsetDateTime::now_local());
    });
    for threads in [1usize, 4, 8] {
        let per_thread = 2_000_000;
        let start = Instant::now();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    for _ in 0..per_thread {
                        black_box(Offset::local_offset());
                    }
                });
            }
        });
        let elapsed = start.elapsed();
        let per_op = elapsed.as_nanos() as f64 / (per_thread * threads) as f64;
        let aggregate = (per_thread * threads) as f64 / elapsed.as_secs_f64() / 1e6;
        println!(
            "Offset::local_offset, {threads} thread(s): {aggregate:.1} M ops/s aggregate ({per_op:.1} ns per completion)"
        );
    }

    black_box(&offsets);
}
