use std::io::{self, BufRead};

fn main() {
    pollster::block_on(solver_bench::initialize());
    println!("ready");
    for craft in io::stdin().lock().lines() {
        let craft = craft.unwrap();
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        rayon::spawn(move || {
            let result = solver_bench::solve(&craft, raphael_solver::AtomicFlag::new());
            send.send(result).unwrap();
        });
        println!("{}", recv.recv().unwrap());
    }
}
