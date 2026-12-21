//! Handing memory back to the operating system between `serve` rebuilds.

/// Returns the memory the allocator holds free to the operating system.
///
/// glibc keeps freed memory in one arena per thread that has used it, so the few hundred MB a rebuild of a large
/// site allocates and frees stays with the process, in more arenas on each rebuild, and `serve` keeps growing.
/// Other allocators and platforms hand memory back themselves, so there this does nothing.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[allow(unsafe_code)]
pub fn give_back() {
    // SAFETY: `malloc_trim` takes no pointers and only releases memory the allocator holds free.
    unsafe {
        libc::malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn give_back() {}
