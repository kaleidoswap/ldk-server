// This file is Copyright its original authors, visible in version control
// history.
//
// This file is licensed under the Apache License, Version 2.0 <LICENSE-APACHE
// or http://www.apache.org/licenses/LICENSE-2.0> or the MIT license
// <LICENSE-MIT or http://opensource.org/licenses/MIT>, at your option.
// You may not use this file except in accordance with one or both of these
// licenses.

use std::collections::HashSet;
use std::hash::Hash;
use std::sync::Mutex;

/// Auto-payment is opt-in. Unknown or replayed invoice events remain unpaid.
pub(crate) struct AutoPayGate<I> {
	ids: Mutex<HashSet<I>>,
}

impl<I: Eq + Hash + Copy> AutoPayGate<I> {
	pub(crate) fn new() -> Self {
		Self { ids: Mutex::new(HashSet::new()) }
	}

	/// Hold event classification until this synchronous offer attempt returns its payment ID.
	pub(crate) fn begin_registration(&self) -> impl FnOnce(I) + '_ {
		let mut ids = self.ids.lock().unwrap();
		move |id| {
			ids.insert(id);
		}
	}

	pub(crate) fn authorize<E>(&self, start: impl FnOnce() -> Result<I, E>) -> Result<I, E> {
		let register = self.begin_registration();
		let id = start()?;
		register(id);
		Ok(id)
	}

	pub(crate) fn take(&self, id: &I) -> bool {
		self.ids.lock().unwrap().remove(id)
	}
}

#[cfg(test)]
mod tests {
	use super::AutoPayGate;
	use std::sync::{mpsc, Arc};
	use std::thread;

	#[test]
	fn fetch_unknown_restart_and_replayed_events_never_auto_pay() {
		let gate = AutoPayGate::<u64>::new();
		assert!(!gate.take(&7));
		gate.authorize(|| Ok::<_, ()>(7)).unwrap();
		assert!(gate.take(&7));
		assert!(!gate.take(&7));
		assert!(!AutoPayGate::<u64>::new().take(&7));
	}

	#[test]
	fn failed_request_does_not_authorize() {
		let gate = AutoPayGate::<u64>::new();
		assert_eq!(gate.authorize(|| Err::<u64, _>("failed")), Err("failed"));
		assert!(!gate.take(&7));
	}

	#[test]
	fn invoice_arriving_during_start_waits_for_explicit_authorization() {
		let gate = Arc::new(AutoPayGate::<u64>::new());
		let (started_tx, started_rx) = mpsc::channel();
		let (event_tx, event_rx) = mpsc::channel();
		let event_gate = Arc::clone(&gate);
		let event = thread::spawn(move || {
			started_rx.recv().unwrap();
			event_tx.send(()).unwrap();
			event_gate.take(&42)
		});
		gate.authorize(|| {
			assert!(gate.ids.try_lock().is_err());
			started_tx.send(()).unwrap();
			event_rx.recv().unwrap();
			Ok::<_, ()>(42)
		})
		.unwrap();
		assert!(event.join().unwrap());
		assert!(!gate.take(&42));
	}
}
