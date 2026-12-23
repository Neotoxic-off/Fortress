//! Runs independent work on several threads. On Windows each file opened, flushed, renamed or
//! deleted costs milliseconds in the file system and the filters around it (antivirus), mostly
//! spent waiting: several of them at once overlap well, where one after another they add up.

use std::panic;
use std::sync::{Mutex, PoisonError};
use std::thread::{self, ScopedJoinHandle};

/// Measured on a solid-state drive with Defender on: 8 threads write and flush small files 4 times
/// faster than one.
const WORKERS: usize = 8;

/// The items not taken yet, with their position.
type Queue<T> = Mutex<std::iter::Enumerate<std::vec::IntoIter<T>>>;

fn take_all<T, R>(queue: &Queue<T>, work: &(impl Fn(T) -> R + Sync)) -> Vec<(usize, R)> {
    let mut done: Vec<(usize, R)> = Vec::new();
    loop {
        // A worker that panicked held no lock while it did: the queue is still whole.
        let next: Option<(usize, T)> = queue.lock().unwrap_or_else(PoisonError::into_inner).next();
        let Some((position, item)): Option<(usize, T)> = next else {
            return done;
        };
        done.push((position, work(item)));
    }
}

/// `work` applied to each item on up to `WORKERS` threads, the results in the order of `items`.
/// The calling thread works too, so all of it gets done even when no thread can start. A panic
/// in `work` reaches the caller once every thread has stopped.
pub fn map<T: Send, R: Send>(
    items: impl IntoIterator<Item = T>,
    work: impl Fn(T) -> R + Sync,
) -> Vec<R> {
    let items: Vec<T> = items.into_iter().collect();
    let helpers: usize = WORKERS.min(items.len()).saturating_sub(1);
    let queue: Queue<T> = Mutex::new(items.into_iter().enumerate());
    let mut results: Vec<(usize, R)> = thread::scope(|scope| {
        let started: Vec<ScopedJoinHandle<'_, Vec<(usize, R)>>> = (0..helpers)
            .map_while(|_| {
                thread::Builder::new()
                    .name("fortress-worker".to_owned())
                    .spawn_scoped(scope, || take_all(&queue, &work))
                    .ok()
            })
            .collect();
        let mut results: Vec<(usize, R)> = take_all(&queue, &work);
        for helper in started {
            match helper.join() {
                Ok(done) => results.extend(done),
                Err(payload) => panic::resume_unwind(payload),
            }
        }
        results
    });
    results.sort_unstable_by_key(|(position, _)| *position);
    results.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Condvar, MutexGuard, WaitTimeoutResult};
    use std::time::Duration;

    const MEETING_TIMEOUT: Duration = Duration::from_secs(10);

    #[test]
    fn map_keeps_the_order_of_the_items() {
        let items: Vec<u64> = (0..1_000).collect();
        let doubled: Vec<u64> = map(items.iter().copied(), |item| item * 2);
        assert_eq!(
            doubled,
            items.iter().map(|item| item * 2).collect::<Vec<u64>>()
        );
    }

    #[test]
    fn map_runs_the_work_once_per_item() {
        let calls: AtomicUsize = AtomicUsize::new(0);
        let results: Vec<usize> = map(0..100, |item| {
            calls.fetch_add(1, Ordering::SeqCst);
            item
        });
        assert_eq!((calls.load(Ordering::SeqCst), results.len()), (100, 100));
    }

    #[test]
    fn map_of_nothing_is_empty() {
        let results: Vec<u8> = map(Vec::<u8>::new(), |item| item);
        assert_eq!(results, Vec::<u8>::new());
    }

    #[test]
    fn map_works_on_several_threads_at_once() {
        // Each call waits for a second one to start: only work done in parallel gets there.
        let arrived: Mutex<usize> = Mutex::new(0);
        let both: Condvar = Condvar::new();
        let met: Vec<bool> = map(0..2, |_| {
            let mut count: MutexGuard<'_, usize> =
                arrived.lock().unwrap_or_else(PoisonError::into_inner);
            *count += 1;
            both.notify_all();
            let (count, _): (MutexGuard<'_, usize>, WaitTimeoutResult) = both
                .wait_timeout_while(count, MEETING_TIMEOUT, |count| *count < 2)
                .unwrap_or_else(PoisonError::into_inner);
            *count >= 2
        });
        assert_eq!(met, [true, true]);
    }

    #[test]
    fn map_whose_work_panics_panics_in_the_caller() {
        let outcome: thread::Result<Vec<u8>> = panic::catch_unwind(|| {
            map(0..20_u8, |item| {
                assert!(item != 13, "item 13 is bad");
                item
            })
        });
        assert!(outcome.is_err());
    }
}
