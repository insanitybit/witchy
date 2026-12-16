//! Values a build has finished with. Freeing a checked program or a plan visits each of its
//! nodes, which the caller would wait for. They are kept here instead: a resident worker
//! frees them after it has answered, another session when its next build starts, and a
//! compiler that runs one build leaves them to the end of the process.
use std::any::Any;
use std::cell::RefCell;
use std::mem::ManuallyDrop;

thread_local! {
    static FINISHED: RefCell<ManuallyDrop<Vec<Box<dyn Any>>>> =
        const { RefCell::new(ManuallyDrop::new(Vec::new())) };
}

/// Free `value` at the next `sweep` on this thread.
pub(super) fn free<T: 'static>(value: T) {
    FINISHED.with_borrow_mut(|finished| finished.push(Box::new(value)));
}

pub(super) fn sweep() {
    // Taken first, so a value's own `drop` may come back here.
    let finished = FINISHED.with_borrow_mut(|finished| std::mem::take(&mut **finished));
    drop(finished);
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    #[test]
    fn a_finished_value_is_freed_by_the_next_sweep() {
        let value = Rc::new(());
        super::free(value.clone());
        super::free(value.clone());
        assert_eq!(Rc::strong_count(&value), 3);
        super::sweep();
        assert_eq!(Rc::strong_count(&value), 1);
        super::sweep();
    }
}
