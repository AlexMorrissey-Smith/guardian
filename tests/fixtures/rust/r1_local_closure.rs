//! A closure that shares a function's name isn't a call to that function.
pub fn run(command: u32) -> u32 {
    options(command)
}

fn options(command: u32) -> u32 {
    let run = |value: u32| value + 1;
    run(command)
}

pub fn count(depth: u32) -> u32 {
    if depth == 0 { 0 } else { count(depth - 1) + 1 }
}
