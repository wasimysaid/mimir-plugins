//! The production stop handshake, isolated from WIT resources for native tests.
use futures::lock::Mutex;
use std::{cell::RefCell, rc::Rc};

pub async fn stop_run<R>(
    current: &RefCell<Option<Rc<R>>>,
    expected: Option<Rc<R>>,
    gate: &Mutex<()>,
    cancel: impl AsyncFnOnce(Option<Rc<R>>) -> Result<bool, String>,
    finish_service: impl AsyncFnOnce() -> Result<(), String>,
) -> Result<Option<bool>, String> {
    let _gate = gate.lock().await;
    // A queued stop targets the run it saw, never a replacement published while
    // it waited. Check before cancellation, receipt deletion or service access.
    let same = match (expected.as_ref(), current.borrow().as_ref()) {
        (Some(expected), Some(current)) => Rc::ptr_eq(expected, current),
        (None, None) => true,
        _ => false,
    };
    if !same {
        return Ok(None);
    }
    let cancelled = cancel(expected).await?;
    // Receipt reconciliation succeeded. Retire even if the service returns its
    // prior failure; the admission gate still excludes restart during its drain.
    *current.borrow_mut() = None;
    finish_service().await?;
    Ok(Some(cancelled))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{executor::block_on, poll};
    use std::cell::Cell;

    #[test]
    fn delayed_second_stop_does_not_touch_restarted_run() {
        block_on(async {
            let gate = Mutex::new(());
            let first = Rc::new("A");
            let current = RefCell::new(Some(first.clone()));
            let captured = current.borrow().clone();
            let lock = gate.lock().await;
            let touched = Cell::new(false);
            let mut delayed = Box::pin(stop_run(
                &current,
                captured,
                &gate,
                async |_| {
                    touched.set(true);
                    Ok(true)
                },
                async || {
                    touched.set(true);
                    Ok(())
                },
            ));
            assert!(poll!(&mut delayed).is_pending());
            drop(lock);
            // Another stop wins admission, completes A, then a start publishes B.
            stop_run(
                &current,
                Some(first),
                &gate,
                async |_| Ok(true),
                async || Ok(()),
            )
            .await
            .unwrap();
            let second = Rc::new("B");
            *current.borrow_mut() = Some(second.clone());
            assert_eq!(delayed.await.unwrap(), None);
            assert!(
                !touched.get(),
                "stale stop must not cancel, erase a receipt or stop B's service"
            );
            assert!(Rc::ptr_eq(current.borrow().as_ref().unwrap(), &second));
        });
    }

    #[test]
    fn prior_service_failure_does_not_block_restart() {
        block_on(async {
            let gate = Mutex::new(());
            let first = Rc::new("A");
            let current = RefCell::new(Some(first.clone()));
            let result = stop_run(
                &current,
                Some(first),
                &gate,
                async |_| Ok(false),
                async || Err("previous service failure".into()),
            )
            .await;
            assert_eq!(result.unwrap_err(), "previous service failure");
            assert!(
                current.borrow().is_none(),
                "failed service result must not strand the stopped run"
            );
            *current.borrow_mut() = Some(Rc::new("B"));
            let expected = current.borrow().clone();
            assert_eq!(
                stop_run(
                    &current,
                    expected,
                    &gate,
                    async |_| Ok(true),
                    async || Ok(())
                )
                .await
                .unwrap(),
                Some(true)
            );
        });
    }

    #[test]
    fn failed_receipt_cancellation_keeps_run_for_retry() {
        block_on(async {
            let gate = Mutex::new(());
            let first = Rc::new("A");
            let current = RefCell::new(Some(first.clone()));
            let result = stop_run(
                &current,
                Some(first.clone()),
                &gate,
                async |_| Err("cancel failed".into()),
                async || panic!("must retain service"),
            )
            .await;
            assert!(result.is_err());
            assert!(Rc::ptr_eq(current.borrow().as_ref().unwrap(), &first));
        });
    }
}
