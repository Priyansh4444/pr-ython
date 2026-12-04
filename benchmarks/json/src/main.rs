use serde::Deserialize;
use serde::de::{SeqAccess, Visitor};
use std::{env, fs, hint::black_box, time::Instant};

#[cfg(feature = "alloc-probe")]
mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct Allocator;
    pub static CALLS: AtomicUsize = AtomicUsize::new(0);
    pub static BYTES: AtomicUsize = AtomicUsize::new(0);

    fn note(size: usize) {
        CALLS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(size, Ordering::Relaxed);
    }

    unsafe impl GlobalAlloc for Allocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            note(layout.size());
            unsafe { System.alloc(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            note(new_size);
            unsafe { System.realloc(ptr, layout, new_size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    pub fn reset() {
        CALLS.store(0, Ordering::Relaxed);
        BYTES.store(0, Ordering::Relaxed);
    }

    pub fn report() {
        eprintln!(
            "alloc plus realloc calls {}, requested bytes {}",
            CALLS.load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed)
        );
    }
}

#[cfg(feature = "alloc-probe")]
#[global_allocator]
static ALLOCATOR: alloc_probe::Allocator = alloc_probe::Allocator;

struct Sum;
impl<'de> Visitor<'de> for Sum {
    type Value = u64;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a row sequence")
    }
    fn visit_seq<S: SeqAccess<'de>>(self, mut rows: S) -> Result<u64, S::Error> {
        let mut sum = 0;
        while let Some(row) = rows.next_element::<Row>()? {
            if row.enabled {
                sum += row.id + row.name.len() as u64;
            }
        }
        Ok(sum)
    }
}

fn streaming(data: &[u8]) -> u64 {
    let mut parser = serde_json::Deserializer::from_slice(data);
    let sum = serde::Deserializer::deserialize_seq(&mut parser, Sum).unwrap();
    parser.end().unwrap();
    sum
}

#[derive(Deserialize)]
struct Row<'a> {
    id: u64,
    enabled: bool,
    #[serde(borrow)]
    name: std::borrow::Cow<'a, str>,
}

fn typed(rows: Vec<Row<'_>>) -> u64 {
    rows.iter()
        .filter(|row| row.enabled)
        .map(|row| row.id + row.name.len() as u64)
        .sum()
}

fn process(
    mode: &str,
    data: &[u8],
    scratch: &mut Vec<u8>,
    buffers: &mut simd_json::Buffers,
) -> u64 {
    match mode {
        "dom" => {
            let v: Vec<serde_json::Value> = serde_json::from_slice(data).unwrap();
            v.iter()
                .filter(|row| row["enabled"].as_bool().unwrap())
                .map(|row| row["id"].as_u64().unwrap() + row["name"].as_str().unwrap().len() as u64)
                .sum()
        }
        "typed" => typed(serde_json::from_slice(data).unwrap()),
        "streaming" => streaming(data),
        "simd" => {
            scratch.clear();
            scratch.extend_from_slice(data);
            typed(simd_json::serde::from_slice_with_buffers(scratch, buffers).unwrap())
        }
        "simd_fresh" => {
            scratch.clear();
            scratch.extend_from_slice(data);
            typed(simd_json::serde::from_slice(scratch).unwrap())
        }
        "memchr" => memchr::memchr_iter(b'{', data).count() as u64,
        "scalar" => data.iter().filter(|&&byte| byte == b'{').count() as u64,
        _ => panic!("unknown benchmark"),
    }
}

fn main() {
    let args: Vec<_> = env::args().collect();
    let mode = &args[1];
    let data = fs::read(&args[2]).unwrap();
    let iterations: usize = args[3].parse().unwrap();
    let mut scratch = Vec::new();
    let mut buffers = simd_json::Buffers::default();
    if iterations == 1 {
        #[cfg(feature = "alloc-probe")]
        alloc_probe::reset();
        let result = process(mode, &data, &mut scratch, &mut buffers);
        #[cfg(feature = "alloc-probe")]
        alloc_probe::report();
        println!("{result}");
        return;
    }

    let modes = if mode == "mixed" {
        vec![
            "dom",
            "typed",
            "streaming",
            "simd",
            "simd_fresh",
            "scalar",
            "memchr",
        ]
    } else {
        vec![mode.as_str()]
    };
    let mut histogram = vec![Vec::with_capacity(iterations); modes.len()];
    let expected: Vec<_> = modes
        .iter()
        .map(|mode| process(mode, &data, &mut scratch, &mut buffers))
        .collect();
    for shift in 0..iterations {
        for offset in 0..modes.len() {
            let i = (shift + offset) % modes.len();
            let start = Instant::now();
            let value = black_box(process(
                modes[i],
                black_box(&data),
                &mut scratch,
                &mut buffers,
            ));
            histogram[i].push(start.elapsed().as_nanos() as f64);
            assert_eq!(value, expected[i]);
        }
    }
    for (i, mode) in modes.iter().enumerate() {
        histogram[i].sort_by(f64::total_cmp);
        let median = histogram[i][iterations / 2];
        println!(
            "{mode:>10} {:>9} bytes {:>10.1} us {:>9.1} MB/s sum {}",
            data.len(),
            median / 1_000.,
            data.len() as f64 * 1_000. / median,
            expected[i]
        );
    }
}
