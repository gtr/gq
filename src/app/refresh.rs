//! Status, info and log finish independently. Only accept newer results
//! for each stream, even if another poll has already started.
#[derive(Default)]
pub(super) struct Refresh {
    current: u64,
    status: u64,
    info: u64,
    log: u64,
    log_requested: u64,
}

impl Refresh {
    pub fn begin(&mut self) -> u64 {
        self.current += 1;
        self.current
    }

    pub fn status_pending(&self) -> bool {
        self.status < self.current
    }

    pub fn switch_worktree(&mut self) {
        *self = Self {
            current: self.current,
            status: self.current,
            info: self.current,
            log: self.current,
            log_requested: self.current,
        };
    }

    pub fn request_log(&mut self) -> Option<u64> {
        advance(&mut self.log_requested, self.current).then_some(self.current)
    }

    pub fn accept_status(&mut self, seq: u64) -> bool {
        advance(&mut self.status, seq)
    }
    pub fn accept_info(&mut self, seq: u64) -> bool {
        advance(&mut self.info, seq)
    }
    pub fn accept_log(&mut self, seq: u64) -> bool {
        advance(&mut self.log, seq)
    }
}

fn advance(last: &mut u64, seq: u64) -> bool {
    if seq <= *last {
        return false;
    }
    *last = seq;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_log_and_handles_late_results() {
        let mut state = Refresh::default();
        let first = state.begin();
        assert_eq!(state.request_log(), Some(first));
        assert!(state.accept_info(first));
        assert_eq!(state.request_log(), None);
        let next = state.begin();
        assert!(state.accept_status(first));
        assert!(state.status_pending());
        assert!(state.accept_status(next));
        assert!(!state.status_pending());
        assert_eq!(state.request_log(), Some(next));
        assert!(state.accept_log(next));
        assert!(!state.accept_log(first));
    }

    #[test]
    fn switch_rejects_all_outstanding_results() {
        let mut state = Refresh::default();
        let old = state.begin();
        state.switch_worktree();
        let new = state.begin();
        assert!(!state.accept_status(old));
        assert!(!state.accept_info(old));
        assert!(!state.accept_log(old));
        assert_eq!(state.request_log(), Some(new));
    }
}
