//! Drop order across an unwind: the oracle is the reference build, and the pass condition is that the drop log under `catch_unwind` is equal to the reference, including a panic that starts in a standard library frame.
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

type Log = Rc<RefCell<String>>;

struct First {
    id: &'static str,
    log: Log,
}

struct Second {
    id: &'static str,
    log: Log,
}

impl First {
    fn new(id: &'static str, log: &Log) -> Self {
        Self {
            id,
            log: Rc::clone(log),
        }
    }
}

impl Second {
    fn new(id: &'static str, log: &Log) -> Self {
        Self {
            id,
            log: Rc::clone(log),
        }
    }
}

impl Drop for First {
    fn drop(&mut self) {
        println!("drop {}", self.id);
        self.log.borrow_mut().push_str(self.id);
        self.log.borrow_mut().push('\n');
    }
}

impl Drop for Second {
    fn drop(&mut self) {
        println!("drop {}", self.id);
        self.log.borrow_mut().push_str(self.id);
        self.log.borrow_mut().push('\n');
    }
}

fn panic_after_construction() {
    let zero = std::hint::black_box(0u32);
    let _ = std::hint::black_box(1u32) / zero;
}

fn panic_in_std_frame() {
    let values: &[u32] = &[41];
    let index = std::hint::black_box(values.len());
    let _ = values[index];
}

fn run(label: &str, trigger: fn()) {
    let log: Log = Rc::new(RefCell::new(String::new()));
    println!("{label}");
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        let first = First::new("first", &log);
        let second = Second::new("second", &log);
        let third = First::new("third", &log);
        trigger();
        drop(first);
        drop(second);
        drop(third);
    }));
    assert!(outcome.is_err());
    print!("{}", log.borrow());
    println!("end {label}");
}

fn main() {
    run("explicit-panic", panic_after_construction);
    run("std-frame-panic", panic_in_std_frame);
}
