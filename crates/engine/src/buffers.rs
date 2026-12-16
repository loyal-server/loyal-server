#![allow(unsafe_code, reason = "V8 takes an allocator as C functions")]
//! `ArrayBuffer` memory lives outside the V8 heap, so the heap limit does not
//! see it. This allocator gives each runtime a fixed budget.

use std::alloc::{Layout, alloc, alloc_zeroed, dealloc};
use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};

use deno_core::v8::{Allocator, RustAllocatorVtable, UniqueRef, new_rust_allocator};

pub struct Budget {
    left: AtomicUsize,
    total: usize,
}

impl Budget {
    fn take(&self, len: usize) -> bool {
        let take = |left: usize| left.checked_sub(len);
        self.left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, take)
            .is_ok()
    }
}

fn layout(len: usize) -> Layout {
    Layout::from_size_align(len.max(1), 16).expect("V8 asked for a valid size")
}

unsafe extern "C" fn allocate(budget: &Budget, len: usize) -> *mut c_void {
    if !budget.take(len) {
        return std::ptr::null_mut();
    }
    unsafe { alloc_zeroed(layout(len)).cast() }
}

unsafe extern "C" fn allocate_uninitialized(budget: &Budget, len: usize) -> *mut c_void {
    if !budget.take(len) {
        return std::ptr::null_mut();
    }
    unsafe { alloc(layout(len)).cast() }
}

unsafe extern "C" fn free(budget: &Budget, data: *mut c_void, len: usize) {
    unsafe { dealloc(data.cast(), layout(len)) };
    budget.left.fetch_add(len, Ordering::SeqCst);
}

unsafe extern "C" fn drop_budget(budget: *const Budget) {
    drop(unsafe { Box::from_raw(budget.cast_mut()) });
}

unsafe extern "C" fn max_allocation_size(budget: &Budget) -> usize {
    budget.total
}

pub fn allocator(total: usize) -> UniqueRef<Allocator> {
    static VTABLE: RustAllocatorVtable<Budget> = RustAllocatorVtable {
        allocate,
        allocate_uninitialized,
        free,
        drop: drop_budget,
        max_allocation_size: Some(max_allocation_size),
    };
    let budget = Box::new(Budget {
        left: AtomicUsize::new(total),
        total,
    });
    // SAFETY: the handle is a `Budget`, which the vtable frees exactly once.
    unsafe { new_rust_allocator(Box::into_raw(budget), &VTABLE) }
}
