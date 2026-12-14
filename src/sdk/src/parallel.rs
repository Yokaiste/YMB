use std::sync::{
    Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub threads: usize,
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            threads: std::thread::available_parallelism().map_or(1, usize::from),
            memory_bytes: 512 << 20,
        }
    }
}

impl Limits {
    pub fn from_env() -> Self {
        let defaults = Self::default();
        let positive = |name: &str| {
            std::env::var(name)
                .ok()?
                .parse::<usize>()
                .ok()
                .filter(|n| *n > 0)
        };
        Self {
            threads: positive("YMB_WORKER_THREADS")
                .unwrap_or(defaults.threads)
                .min(defaults.threads),
            memory_bytes: positive("YMB_MEMORY_BUDGET_MIB")
                .map(|mib| mib.saturating_mul(1 << 20))
                .unwrap_or(defaults.memory_bytes),
        }
    }
}

pub struct Cost {
    pub memory_bytes: usize,
    pub work_bytes: usize,
}

impl From<usize> for Cost {
    fn from(bytes: usize) -> Self {
        Self {
            memory_bytes: bytes,
            work_bytes: bytes,
        }
    }
}

struct Queue {
    pending: Vec<(usize, usize)>,
    used: usize,
}

struct Reservation<'a> {
    queue: &'a Mutex<Queue>,
    ready: &'a Condvar,
    aborted: &'a AtomicBool,
    bytes: usize,
    completed: bool,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        if !self.completed {
            self.aborted.store(true, Ordering::Release);
        }
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).used -= self.bytes;
        self.ready.notify_all();
    }
}

/// Return independent results in input order, admitting jobs by their estimated peak memory.
pub fn map<T: Sync, R: Send, C: Into<Cost>>(
    items: &[T],
    limits: Limits,
    memory: impl Fn(&T) -> C,
    run: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    let budget = limits.memory_bytes.max(1);
    let costs: Vec<Cost> = items.iter().map(|item| memory(item).into()).collect();
    let total = costs
        .iter()
        .fold(0usize, |sum, cost| sum.saturating_add(cost.work_bytes));
    let workers = limits
        .threads
        .max(1)
        .min(items.len())
        .min((total / (256 << 10)).max(1));
    if workers <= 1 {
        return items.iter().map(run).collect();
    }
    // Schedule largest jobs first (LPT) to minimize tail latency on skewed workloads.
    let mut pending: Vec<(usize, usize, usize)> = costs
        .into_iter()
        .enumerate()
        .map(|(i, cost)| (i, cost.memory_bytes.max(1).min(budget), cost.work_bytes))
        .collect();
    pending.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.cmp(&a.1)));
    let queue = Mutex::new(Queue {
        pending: pending.into_iter().map(|(i, mem, _)| (i, mem)).collect(),
        used: 0,
    });
    let ready = Condvar::new();
    let aborted = AtomicBool::new(false);
    let results: Vec<Mutex<Option<R>>> = (0..items.len()).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let (queue, ready, aborted, results, run) = (&queue, &ready, &aborted, &results, &run);
            scope.spawn(move || {
                loop {
                    let mut state = queue.lock().unwrap_or_else(|e| e.into_inner());
                    let (index, bytes) = loop {
                        if aborted.load(Ordering::Acquire) || state.pending.is_empty() {
                            return;
                        }
                        if let Some(pos) = state
                            .pending
                            .iter()
                            .position(|(_, bytes)| *bytes <= budget - state.used)
                        {
                            let job = state.pending.swap_remove(pos);
                            state.used += job.1;
                            break job;
                        }
                        state = ready.wait(state).unwrap_or_else(|e| e.into_inner());
                    };
                    drop(state);
                    let mut reservation = Reservation {
                        queue,
                        ready,
                        aborted,
                        bytes,
                        completed: false,
                    };
                    let value = run(&items[index]);
                    *results[index].lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
                    reservation.completed = true;
                }
            });
        }
    });
    results
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|e| e.into_inner())
                .expect("worker omitted a result")
        })
        .collect()
}
