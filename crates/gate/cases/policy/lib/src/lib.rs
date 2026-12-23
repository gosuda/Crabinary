struct Guard {
    value: u32,
}

impl Drop for Guard {
    fn drop(&mut self) {
        std::hint::black_box(self.value);
    }
}

fn may_unwind(value: u32) -> u32 {
    if value == u32::MAX {
        panic!("overflow");
    }
    value.wrapping_add(1)
}

pub fn work(value: u32) -> u32 {
    let guard = Guard { value };
    let result = may_unwind(value);
    result + guard.value
}
