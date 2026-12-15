use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Abbruchsignal mit unterbrechbarem Warten (Gegenstück zu .NETs `CancellationToken`).
/// Klone teilen sich denselben Zustand.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<(Mutex<bool>, Condvar)>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Löst den Abbruch aus und weckt alle Wartenden sofort.
    pub fn cancel(&self) {
        let (flag, cond) = &*self.0;
        *flag.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cond.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0 .0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Wartet höchstens `timeout`. Liefert `true`, wenn (vorher oder währenddessen) abgebrochen wurde.
    pub fn wait(&self, timeout: Duration) -> bool {
        let (flag, cond) = &*self.0;
        let deadline = Instant::now() + timeout;
        let mut cancelled = flag.lock().unwrap_or_else(|e| e.into_inner());
        while !*cancelled {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) else {
                break;
            };
            cancelled = cond
                .wait_timeout(cancelled, remaining)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wait_times_out_without_cancel() {
        let token = CancelToken::new();
        assert!(!token.wait(Duration::from_millis(10)));
    }

    #[test]
    fn cancel_interrupts_wait() {
        let token = CancelToken::new();
        let waiter = token.clone();
        let handle = std::thread::spawn(move || {
            let start = Instant::now();
            (waiter.wait(Duration::from_secs(30)), start.elapsed())
        });
        std::thread::sleep(Duration::from_millis(50));
        token.cancel();
        let (cancelled, elapsed) = handle.join().unwrap();
        assert!(cancelled);
        assert!(elapsed < Duration::from_secs(5));
        assert!(token.is_cancelled());
    }
}
