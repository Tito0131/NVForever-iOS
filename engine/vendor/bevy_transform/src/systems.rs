use crate::{
    components::{GlobalTransform, Transform, TransformTreeChanged},
    helper::TransformHelper,
};

use bevy_ecs::{prelude::*, query::QueryFilter};

// Avoid launching the channel-based traversal pipeline for a handful
// of dirty entities. Dense work retains the original parallel algorithm.
#[cfg(all(target_os = "ios", feature = "std"))]
fn platinum_sparse_transforms_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_SPARSE_TRANSFORMS")
        .as_deref() != Some(std::ffi::OsStr::new("0")))
}
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
const PLATINUM_SPARSE_DIRTY_LIMIT: usize = 256;
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_SPARSE_PASSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_SPARSE_MARKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_DENSE_PASSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

// One parallel table scan, followed by a generation-aware, deduplicated
// hierarchy walk. Avoid a producer/traversal/consumer channel pipeline for
// moderate changes; reserve it for large streaming bursts.
// Apple: https://developer.apple.com/videos/play/tech-talks/110147/
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
fn platinum_batched_dirty_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_BATCHED_DIRTY_TREES")
        .as_deref() == Some(std::ffi::OsStr::new("1")))
}
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
const PLATINUM_BATCHED_DIRTY_LIMIT: usize = 4096;
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_BATCHED_DIRTY_PASSES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_BATCHED_DIRTY_MARKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Counts channel-free dirty-tree passes and unique marks.
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
pub fn platinum_batched_dirty_totals() -> (bool,u64,u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_batched_dirty_enabled(), PLATINUM_BATCHED_DIRTY_PASSES.load(Relaxed), PLATINUM_BATCHED_DIRTY_MARKS.load(Relaxed))
}
#[cfg(all(target_os = "ios", not(feature = "multi_threaded")))]
pub fn platinum_batched_dirty_totals() -> (bool,u64,u64) { (false,0,0) }

/// Cumulative scheduling-path counts, not measured CPU savings.
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
pub fn platinum_transform_totals() -> (bool, u64, u64, u64) {
    use core::sync::atomic::Ordering::Relaxed;
    (platinum_sparse_transforms_enabled(), PLATINUM_SPARSE_PASSES.load(Relaxed),
        PLATINUM_SPARSE_MARKS.load(Relaxed), PLATINUM_DENSE_PASSES.load(Relaxed))
}
// The original polling implementation remains available for A/B testing.
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
fn platinum_park_transform_workers() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("NVF_PLATINUM_TRANSFORM_WORKER_PARK")
        .as_deref() != Some(std::ffi::OsStr::new("0")))
}
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
static PLATINUM_TRANSFORM_PARKS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// Cumulative blocking waits by transform traversal workers.
#[cfg(all(target_os = "ios", feature = "multi_threaded"))]
pub fn platinum_transform_worker_totals() -> (bool, u64) {
    (platinum_park_transform_workers(), PLATINUM_TRANSFORM_PARKS.load(core::sync::atomic::Ordering::Relaxed))
}
/// Worker parking is unavailable without parallel transforms.
#[cfg(all(target_os = "ios", not(feature = "multi_threaded")))]
pub fn platinum_transform_worker_totals() -> (bool, u64) { (false, 0) }

/// Cumulative scheduling-path counts for builds without parallel transforms.
#[cfg(all(target_os = "ios", not(feature = "multi_threaded")))]
pub fn platinum_transform_totals() -> (bool, u64, u64, u64) { (false, 0, 0, 0) }

/// Generic system that propagates transforms,
/// using [`TransformHelper`] for any entity matching the filter `F`.
/// Useful for moving and rendering in the same frame.
pub fn propagate_transforms_for<F: QueryFilter + 'static>(
    tf_helper: TransformHelper,
    mut query: Query<(Entity, &mut GlobalTransform), F>,
) {
    for (entity, mut gtf) in query.iter_mut() {
        let result = tf_helper
            .compute_global_transform(entity)
            .inspect_err(|_err| {
                #[cfg(feature = "trace")]
                bevy_utils::once!(tracing::warn!(
                    "Failed to compute GlobalTransform for entity {:?}: {:?}",
                    entity,
                    _err
                ));
            });

        if let Ok(computed) = result {
            *gtf = computed;
        }
    }
}

#[cfg(feature = "multi_threaded")]
pub use parallel::propagate_parent_transforms;
#[cfg(not(feature = "multi_threaded"))]
pub use serial::propagate_parent_transforms;

/// Update [`GlobalTransform`] component of entities that aren't in the hierarchy
///
/// Third party plugins should ensure that this is used in concert with
/// [`propagate_parent_transforms`] and [`mark_dirty_trees`].
pub fn sync_simple_transforms(
    mut query: ParamSet<(
        Query<
            (&Transform, &mut GlobalTransform),
            (
                Or<(Changed<Transform>, Added<GlobalTransform>)>,
                Without<ChildOf>,
                Without<Children>,
            ),
        >,
        Query<(Ref<Transform>, &mut GlobalTransform), (Without<ChildOf>, Without<Children>)>,
    )>,
    mut orphaned: RemovedComponents<ChildOf>,
) {
    // Preserve change ticks when the matrix is actually identical.
    #[cfg(all(target_os = "ios", feature = "std"))]
    let retain_unchanged = platinum_sparse_transforms_enabled();
    #[cfg(not(all(target_os = "ios", feature = "std")))]
    let retain_unchanged = false;
    // Update changed entities.
    #[cfg(feature = "multi_threaded")]
    query
        .p0()
        .par_iter_mut()
        .for_each(|(transform, mut global_transform)| {
            let computed = GlobalTransform::from(*transform);
            if retain_unchanged {
                global_transform.set_if_neq(computed);
            } else {
                *global_transform = computed;
            }
        });
    #[cfg(not(feature = "multi_threaded"))]
    query
        .p0()
        .iter_mut()
        .for_each(|(transform, mut global_transform)| {
            let computed = GlobalTransform::from(*transform);
            if retain_unchanged {
                global_transform.set_if_neq(computed);
            } else {
                *global_transform = computed;
            }
        });
    // Update orphaned entities.
    let mut query = query.p1();
    let mut iter = query.iter_many_mut(orphaned.read()).matched();
    while let Some((transform, mut global_transform)) = iter.fetch_next() {
        if !transform.is_changed() && !global_transform.is_added() {
            let computed = GlobalTransform::from(*transform);
            if retain_unchanged {
                global_transform.set_if_neq(computed);
            } else {
                *global_transform = computed;
            }
        }
    }
}

/// Configure the behavior of static scene optimizations for [`Transform`] propagation.
///
/// For scenes with many static entities, it is much faster to track trees of unchanged
/// [`Transform`]s and skip these during the expensive transform propagation step. If your scene is
/// very dynamic, the cost of tracking these trees can exceed the performance benefits. By default,
/// static scene optimization is enabled.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
#[cfg_attr(feature = "bevy_reflect", derive(bevy_reflect::Reflect))]
pub enum StaticTransformOptimizations {
    /// Enable static scene optimizations.
    #[default]
    Enabled,
    /// Disable static scene optimizations.
    Disabled,
}

impl StaticTransformOptimizations {
    /// Returns `true` if static scene optimizations are enabled.
    #[inline]
    pub fn is_enabled(&self) -> bool {
        *self == StaticTransformOptimizations::Enabled
    }
}

/// Optimization for static scenes.
///
/// Propagates a "dirty bit" up the hierarchy towards ancestors. Transform propagation can ignore
/// entire subtrees of the hierarchy if it encounters an entity without the dirty bit.
///
/// Configure behavior with [`StaticTransformOptimizations`].
pub fn mark_dirty_trees(
    changed: Query<Entity, Or<(Changed<Transform>, Changed<ChildOf>, Added<GlobalTransform>)>>,
    mut orphaned: RemovedComponents<ChildOf>,
    mut transforms: Query<&mut TransformTreeChanged>,
    parents: Query<&ChildOf>,
    static_optimizations: Res<StaticTransformOptimizations>,
    #[cfg(all(target_os = "ios", feature = "multi_threaded"))]
    mut sparse_entities: Local<alloc::vec::Vec<Entity>>,
    #[cfg(all(target_os = "ios", feature = "multi_threaded"))]
    mut sparse_visited: Local<bevy_ecs::entity::EntityHashSet>,
    #[cfg(all(target_os = "ios", feature = "multi_threaded"))]
    mut batched_entities: Local<bevy_utils::Parallel<alloc::vec::Vec<Entity>>>,
    // Cached allocations for multi-threaded parallel implementation
    #[cfg(feature = "multi_threaded")] mut shared_bitset: Local<
        alloc::vec::Vec<core::sync::atomic::AtomicU64>,
    >,
    #[cfg(feature = "multi_threaded")] mut local_bitset: Local<
        bevy_utils::Parallel<alloc::vec::Vec<u64>>,
    >,
    #[cfg(feature = "multi_threaded")] mut consumer_channels: Local<
        bevy_utils::BufferedChannel<Entity>,
    >,
    #[cfg(feature = "multi_threaded")] mut traversal_channels: Local<
        bevy_utils::BufferedChannel<Entity>,
    >,
) {
    if !static_optimizations.is_enabled() {
        return;
    }

    // Simple serial implementation that iterates changed entities and traverses the tree.
    #[cfg(not(feature = "multi_threaded"))]
    for entity in changed.iter().chain(orphaned.read()) {
        let mut next = entity;
        while let Ok(mut tree) = transforms.get_mut(next) {
            if tree.is_changed() && !tree.is_added() {
                // If the component was changed, this part of the tree has already been processed.
                // Ignore this if the change was caused by the component being added.
                break;
            }
            tree.set_changed();
            if let Ok(parent) = parents.get(next).map(ChildOf::parent) {
                next = parent;
            } else {
                break;
            };
        }
    }

    #[cfg(all(target_os = "ios", feature = "multi_threaded"))]
    if platinum_sparse_transforms_enabled() {
        use core::sync::atomic::Ordering::Relaxed;
        // Stop probing as soon as a dense workload is proven. Do not
        // consume removal events until the sparse path is selected.
        sparse_entities.clear();
        // Large streaming removals are dense workloads too. Count unread
        // events without consuming them; leave the original parallel
        // pipeline in charge when either input exceeds the serial budget.
        let orphan_count = orphaned.len();
        let remaining = PLATINUM_SPARSE_DIRTY_LIMIT.saturating_sub(orphan_count);
        if orphan_count <= PLATINUM_SPARSE_DIRTY_LIMIT {
            sparse_entities.extend(changed.iter().take(remaining + 1));
        }
        if orphan_count <= PLATINUM_SPARSE_DIRTY_LIMIT && sparse_entities.len() <= remaining {
            sparse_visited.clear();
            let mut marks = 0u64;
            // Track entity identities including generations, not stale ticks.
            for mut entity in sparse_entities.drain(..).chain(orphaned.read()) {
                loop {
                    if !sparse_visited.insert(entity) { break; }
                    if let Ok(mut tree) = transforms.get_mut(entity) {
                        tree.set_changed();
                        marks += 1;
                    }
                    match parents.get(entity).ok().map(ChildOf::parent) {
                        Some(parent) => entity = parent,
                        None => break,
                    }
                }
            }
            PLATINUM_SPARSE_PASSES.fetch_add(1, Relaxed);
            PLATINUM_SPARSE_MARKS.fetch_add(marks, Relaxed);
            return;
        }
        sparse_entities.clear();
        if platinum_batched_dirty_enabled() && orphan_count <= PLATINUM_BATCHED_DIRTY_LIMIT {
            // Changed<> scans are table scans; use the existing task pool once.
            // The buffers are thread-local, so collection requires no channel
            // sends or shared atomic operation for individual entities.
            changed.par_iter().for_each_init(
                || batched_entities.borrow_local_mut(),
                |outbox, entity| {
                    // One extra entry is a sentinel for the large-burst
                    // fallback. Bound scratch memory per scan worker even
                    // during whole-world loads.
                    if outbox.len() <= PLATINUM_BATCHED_DIRTY_LIMIT { outbox.push(entity); }
                },
            );
            let count = batched_entities.iter_mut().map(|batch| batch.len()).sum::<usize>();
            if count <= PLATINUM_BATCHED_DIRTY_LIMIT.saturating_sub(orphan_count) {
                sparse_visited.clear();
                let mut marks = 0u64;
                // Process current full Entity identities, including generations.
                // Every changed leaf and orphan propagates up its ancestor chain.
                // Shared ancestors are marked exactly once per invocation.
                for mut entity in batched_entities.iter_mut().flat_map(|batch| batch.drain(..)).chain(orphaned.read()) {
                    loop {
                        if !sparse_visited.insert(entity) { break; }
                        if let Ok(mut tree) = transforms.get_mut(entity) {
                            tree.set_changed();
                            marks += 1;
                        }
                        match parents.get(entity).ok().map(ChildOf::parent) {
                            Some(parent) => entity = parent,
                            None => break,
                        }
                    }
                }
                PLATINUM_BATCHED_DIRTY_PASSES.fetch_add(1, Relaxed);
                PLATINUM_BATCHED_DIRTY_MARKS.fetch_add(marks, Relaxed);
                return;
            }
            // Streaming burst: preserve all removal events for the existing
            // parallel traversal. Keep allocation capacity for reuse.
            for batch in batched_entities.iter_mut() { batch.clear(); }
        }
        PLATINUM_DENSE_PASSES.fetch_add(1, Relaxed);
    }

    // Concurrent and parallel implementation with three sets of asynchronous workers:
    //
    // - producer: (single) finds all changed or orphaned entities and sends a message in a channel
    // - traversal: (many) read incoming messages from producer, traverse hierarchy using atomics to
    //      cooperatively early exit across threads, send newly changed entities to consumer.
    // - consumer: (single) read incoming messages from traversal
    //
    // These workers are all running both parallelly and concurrently. They are spawned at the start
    // of the scope and asynchronously await incoming batches of work. This allows the entire
    // pipeline to start working as soon as there is available work to process, instead of running
    // each stage serially with inner parallelism.
    #[cfg(feature = "multi_threaded")]
    {
        use bevy_tasks::ComputeTaskPool;
        use core::sync::atomic::Ordering;
        #[cfg(feature = "trace")]
        use tracing::{info_span, Instrument};

        ComputeTaskPool::get().scope(|scope| {
            traversal_channels.chunk_size = 1024;
            consumer_channels.chunk_size = 1024;
            let (traversal_rx, traversal_tx) = traversal_channels.unbounded();
            let (consumer_rx, mut consumer_tx) = consumer_channels.unbounded();
            let shared_bitset: &[core::sync::atomic::AtomicU64] = &shared_bitset;
            let local_bitset = &*local_bitset;
            let parents_ref = &parents;

            // Consumer: drain the channel of moved entities and call set_changed() on the marker.
            scope.spawn({
                let fut = async move {
                    while let Ok(mut chunk) = consumer_rx.recv().await {
                        for entity in chunk.drain() {
                            if let Ok(mut tree) = transforms.get_mut(entity) {
                                tree.set_changed();
                            }
                        }
                    }
                };
                #[cfg(feature = "trace")]
                let fut = fut.instrument(info_span!("consumer_mark_dirty"));
                fut
            });

            // Traversal: each task loops until the producer channel is exhausted, walking each
            // entity's ancestor chain and forwarding newly marked entities to the consumer task.
            for _ in 0..(ComputeTaskPool::get().thread_num() - 1).max(1) {
                let traversal_rx = traversal_rx.clone();
                let mut consumer_tx = consumer_tx.clone();
                scope.spawn({
                    let fut = async move {
                        while let Ok(mut chunk) = traversal_rx.recv().await {
                            for mut entity in chunk.drain() {
                                let mut first_iteration = true;
                                'traverse_hierarchy: loop {
                                    let idx = entity.index().index() as usize;
                                    let word = idx / 64;
                                    let bit = 1u64 << (idx % 64);

                                    #[expect(
                                        clippy::redundant_else,
                                        reason = "Without the else, fails to compile due to async"
                                    )]
                                    if word < shared_bitset.len()
                                        && shared_bitset[word].fetch_or(bit, Ordering::Relaxed)
                                            & bit
                                            != 0
                                    {
                                        // Common path: atomic OR into the shared bitset.
                                        // If the entity was already visited, we can stop climbing.
                                        break 'traverse_hierarchy;
                                    } else {
                                        // Overflow: entity index exceeds shared bitset capacity.
                                        // Use a per-task local bitset for intra-task early exit.
                                        let overflow = &mut *local_bitset.borrow_local_mut();
                                        if word < overflow.len() && overflow[word] & bit != 0 {
                                            break 'traverse_hierarchy;
                                        }
                                        if word >= overflow.len() {
                                            overflow.resize(word + 1, 0u64);
                                        }
                                        overflow[word] |= bit;
                                    }

                                    // If we have not hit a break yet, it's the first time we've
                                    // seen this entity, so it should be sent to the consumer.
                                    if first_iteration {
                                        first_iteration = false;
                                    } else {
                                        // The first iteration (leaf) has already been sent to the
                                        // consumer by the producer; we don't need to send it again.
                                        consumer_tx.send(entity).await.ok();
                                    }

                                    match parents_ref.get(entity).ok().map(ChildOf::parent) {
                                        Some(parent) => entity = parent,
                                        None => break 'traverse_hierarchy,
                                    }
                                }
                            }
                        }
                    };
                    #[cfg(feature = "trace")]
                    let fut = fut.instrument(info_span!("par_traversal_mark_dirty"));
                    fut
                });
            }

            // Producer: Feed changed entities and orphans into producer tasks. The senders are
            // dropped at the end of this closure, closing the channel and allowing the other tasks
            // to exit.
            //
            // Note that we send changed entities directly to the consumer as well; we do this to
            // start feeding it work as soon as possible. The traversal worker should skip sending
            // these leaves to the consumer because they have already been sent here.
            let mut producer = move || {
                for entity in orphaned.read() {
                    let _ = consumer_tx.send_blocking(entity);
                }
                // Changed<> table scans are slow, so we parallelize them to improve performance.
                changed.par_iter().for_each_init(
                    || (traversal_tx.clone(), consumer_tx.clone()),
                    |(traversal_tx, consumer_tx), entity| {
                        let _ = traversal_tx.send_blocking(entity);
                        let _ = consumer_tx.send_blocking(entity);
                    },
                );
            };
            #[cfg(feature = "trace")]
            info_span!("producer_mark_dirty").in_scope(&mut producer);
            #[cfg(not(feature = "trace"))]
            producer();
        });

        // Merge thread-local bitsets into the shared bitset, growing it to accommodate the largest
        // entity index we have encountered so far. At steady-state, these local bitsets stay empty.
        for local_bitset in local_bitset.iter_mut() {
            if local_bitset.is_empty() {
                continue;
            }
            if local_bitset.len() > shared_bitset.len() {
                shared_bitset.resize_with(local_bitset.len(), Default::default);
            }
            local_bitset.clear();
        }

        // Reset the bitset for the next frame while preserving the `Vec` length. Using `clear()`
        // would shrink the length to 0 and force every entity through the overflow path next frame.
        for w in shared_bitset.iter() {
            w.store(0, Ordering::Relaxed);
        }
    }
}

// TODO: This serial implementation isn't actually serial, it parallelizes across the roots.
// Additionally, this couples "no_std" with "single_threaded" when these two features should be
// independent.
//
// What we want to do in a future refactor is take the current "single threaded" implementation, and
// actually make it single threaded. This will remove any overhead associated with working on a task
// pool when you only have a single thread, and will have the benefit of removing the need for any
// unsafe. We would then make the multithreaded implementation work across std and no_std, but this
// is blocked a no_std compatible Channel, which is why this TODO is not yet implemented.
//
// This complexity might also not be needed. If the multithreaded implementation on a single thread
// is as fast as the single threaded implementation, we could simply remove the entire serial
// module, and make the multithreaded module no_std compatible.
//
/// Serial hierarchy traversal. Useful in `no_std` or single threaded contexts.
#[cfg(not(feature = "multi_threaded"))]
mod serial {
    use crate::prelude::*;
    use alloc::vec::Vec;
    use bevy_ecs::prelude::*;

    /// Update [`GlobalTransform`] component of entities based on entity hierarchy and [`Transform`]
    /// component.
    ///
    /// Third party plugins should ensure that this is used in concert with
    /// [`sync_simple_transforms`](super::sync_simple_transforms) and
    /// [`mark_dirty_trees`](super::mark_dirty_trees).
    pub fn propagate_parent_transforms(
        mut root_query: Query<
            (Entity, &Children, Ref<Transform>, &mut GlobalTransform),
            Without<ChildOf>,
        >,
        mut orphaned: RemovedComponents<ChildOf>,
        transform_query: Query<
            (Ref<Transform>, &mut GlobalTransform, Option<&Children>),
            With<ChildOf>,
        >,
        child_query: Query<(Entity, Ref<ChildOf>), With<GlobalTransform>>,
        mut orphaned_entities: Local<Vec<Entity>>,
    ) {
        orphaned_entities.clear();
        orphaned_entities.extend(orphaned.read());
        orphaned_entities.sort_unstable();
        root_query.par_iter_mut().for_each(
        |(entity, children, transform, mut global_transform)| {
            let changed = transform.is_changed() || global_transform.is_added() || orphaned_entities.binary_search(&entity).is_ok();
            if changed {
                *global_transform = GlobalTransform::from(*transform);
            }

            for (child, child_of) in child_query.iter_many(children).matched() {
                assert_eq!(
                    child_of.parent(), entity,
                    "Malformed hierarchy. This probably means that your hierarchy has been improperly maintained, or contains a cycle"
                );
                // SAFETY:
                // - `child` must have consistent parentage, or the above assertion would panic.
                //   Since `child` is parented to a root entity, the entire hierarchy leading to it
                //   is consistent.
                // - We may operate as if all descendants are consistent, since
                //   `propagate_recursive` will panic before continuing to propagate if it
                //   encounters an entity with inconsistent parentage.
                // - Since each root entity is unique and the hierarchy is consistent and
                //   forest-like, other root entities' `propagate_recursive` calls will not conflict
                //   with this one.
                // - Since this is the only place where `transform_query` gets used, there will be
                //   no conflicting fetches elsewhere.
                #[expect(unsafe_code, reason = "`propagate_recursive()` is unsafe due to its use of `Query::get_unchecked()`.")]
                unsafe {
                    propagate_recursive(
                        &global_transform,
                        &transform_query,
                        &child_query,
                        child,
                        changed || child_of.is_changed(),
                    );
                }
            }
        },
    );
    }

    /// Recursively propagates the transforms for `entity` and all of its descendants.
    ///
    /// # Panics
    ///
    /// If `entity`'s descendants have a malformed hierarchy, this function will panic occur before
    /// propagating the transforms of any malformed entities and their descendants.
    ///
    /// # Safety
    ///
    /// - While this function is running, `transform_query` must not have any fetches for `entity`,
    ///   nor any of its descendants.
    /// - The caller must ensure that the hierarchy leading to `entity` is well-formed and must
    ///   remain as a tree or a forest. Each entity must have at most one parent.
    #[expect(
        unsafe_code,
        reason = "This function uses `Query::get_unchecked()`, which can result in multiple mutable references if the preconditions are not met."
    )]
    unsafe fn propagate_recursive(
        parent: &GlobalTransform,
        transform_query: &Query<
            (Ref<Transform>, &mut GlobalTransform, Option<&Children>),
            With<ChildOf>,
        >,
        child_query: &Query<(Entity, Ref<ChildOf>), With<GlobalTransform>>,
        entity: Entity,
        mut changed: bool,
    ) {
        let (global_matrix, children) = {
            let Ok((transform, mut global_transform, children)) =
            // SAFETY: This call cannot create aliased mutable references.
            //   - The top level iteration parallelizes on the roots of the hierarchy.
            //   - The caller ensures that each child has one and only one unique parent throughout
            //     the entire hierarchy.
            //
            // For example, consider the following malformed hierarchy:
            //
            //     A
            //   /   \
            //  B     C
            //   \   /
            //     D
            //
            // D has two parents, B and C. If the propagation passes through C, but the ChildOf
            // component on D points to B, the above check will panic as the origin parent does
            // match the recorded parent.
            //
            // Also consider the following case, where A and B are roots:
            //
            //  A       B
            //   \     /
            //    C   D
            //     \ /
            //      E
            //
            // Even if these A and B start two separate tasks running in parallel, one of them will
            // panic before attempting to mutably access E.
            (unsafe { transform_query.get_unchecked(entity) }) else {
                return;
            };

            changed |= transform.is_changed() || global_transform.is_added();
            if changed {
                *global_transform = parent.mul_transform(*transform);
            }
            (global_transform, children)
        };

        let Some(children) = children else { return };
        for (child, child_of) in child_query.iter_many(children).matched() {
            assert_eq!(
            child_of.parent(), entity,
            "Malformed hierarchy. This probably means that your hierarchy has been improperly maintained, or contains a cycle"
        );
            // SAFETY: The caller guarantees that `transform_query` will not be fetched for any
            // descendants of `entity`, so it is safe to call `propagate_recursive` for each child.
            //
            // The above assertion ensures that each child has one and only one unique parent
            // throughout the entire hierarchy.
            unsafe {
                propagate_recursive(
                    global_matrix.as_ref(),
                    transform_query,
                    child_query,
                    child,
                    changed || child_of.is_changed(),
                );
            }
        }
    }
}

// TODO: Relies on `std` until a `no_std` `mpsc` channel is available.
//
/// Parallel hierarchy traversal with a batched work sharing scheduler. Often 2-5 times faster than
/// the serial version.
#[cfg(feature = "multi_threaded")]
mod parallel {
    use crate::prelude::*;
    // TODO: this implementation could be used in no_std if there are equivalents of these.
    use crate::systems::StaticTransformOptimizations;
    use alloc::{sync::Arc, vec::Vec};
    use bevy_ecs::{entity::UniqueEntitySlice, prelude::*, system::lifetimeless::Read};
    use bevy_tasks::{ComputeTaskPool, TaskPool};
    use bevy_utils::Parallel;
    use core::sync::atomic::{AtomicI32, Ordering};
    use std::sync::{
        mpsc::{Receiver, Sender},
        Condvar, Mutex,
    };

    /// Update [`GlobalTransform`] component of entities based on entity hierarchy and [`Transform`]
    /// component.
    ///
    /// Third party plugins should ensure that this is used in concert with
    /// [`sync_simple_transforms`](super::sync_simple_transforms) and
    /// [`mark_dirty_trees`](super::mark_dirty_trees).
    pub fn propagate_parent_transforms(
        mut queue: Local<WorkQueue>,
        mut roots: Query<
            (
                Entity,
                Ref<Transform>,
                &mut GlobalTransform,
                &Children,
                Ref<TransformTreeChanged>,
            ),
            Without<ChildOf>,
        >,
        nodes: NodeQuery,
        static_optimizations: Res<StaticTransformOptimizations>,
    ) {
        #[cfg(target_os = "ios")]
        let retain_unchanged = super::platinum_sparse_transforms_enabled()
            && static_optimizations.is_enabled();
        #[cfg(not(target_os = "ios"))]
        let retain_unchanged = false;
        // Process roots in parallel, seeding the work queue
        roots.par_iter_mut().for_each_init(
            || queue.local_queue.borrow_local_mut(),
            |outbox, (parent, transform, mut parent_transform, children, transform_tree)| {
                if static_optimizations.is_enabled() && !transform_tree.is_changed() {
                    // Early exit if the subtree is static and the optimization is enabled.
                    return;
                }

                let computed = GlobalTransform::from(*transform);
                if retain_unchanged {
                    parent_transform.set_if_neq(computed);
                } else {
                    *parent_transform = computed;
                }

                // SAFETY: the parent entities passed into this function are taken from iterating
                // over the root entity query. Queries iterate over disjoint entities, preventing
                // mutable aliasing, and making this call safe.
                #[expect(unsafe_code, reason = "Mutating disjoint entities in parallel")]
                unsafe {
                    propagate_descendants_unchecked(
                        parent,
                        parent_transform,
                        children,
                        &nodes,
                        outbox,
                        &queue,
                        &static_optimizations,
                        // Need to revisit this single-max-depth by profiling more representative
                        // scenes. It's possible that it is actually beneficial to go deep into the
                        // hierarchy to build up a good task queue before starting the workers.
                        // However, we avoid this for now to prevent cases where only a single
                        // thread is going deep into the hierarchy while the others sit idle, which
                        // is the problem that the tasks sharing workers already solve.
                        1,
                    );
                }
            },
        );
        // Send all tasks in thread local outboxes *after* roots are processed to reduce the total
        // number of channel sends by avoiding sending partial batches.
        let sent = queue.send_batches();
        if sent == 0 {
            return; // No work, don't bother spawning any tasks
        }

        // NVForever (#4790) [design]: single batch runs inline without waking ComputeTaskPool workers.
        if sent == 1 {
            propagation_worker(&queue, &nodes, &static_optimizations);
            return;
        }

        // NVForever (#4790) [design]: spawn only as many workers as there are extra batches
        // (capped to avoid many idle threads spinning on the shared receiver mutex for deep skeletons).
        let task_pool = ComputeTaskPool::get_or_init(TaskPool::default);
        let extra_workers = (sent - 1).min(task_pool.thread_num().saturating_sub(1)).min(4);
        task_pool.scope(|s| {
            (0..extra_workers).for_each(|_| {
                s.spawn(async { propagation_worker(&queue, &nodes, &static_optimizations) });
            });
            propagation_worker(&queue, &nodes, &static_optimizations);
        });
    }

    /// A parallel worker that will consume processed parent entities from the queue, and push
    /// children to the queue once it has propagated their [`GlobalTransform`].
    #[inline]
    fn propagation_worker(
        queue: &WorkQueue,
        nodes: &NodeQuery,
        static_optimizations: &StaticTransformOptimizations,
    ) {
        #[cfg(feature = "trace")]
        let _span = tracing::info_span!("transform propagation worker").entered();

        let mut outbox = queue.local_queue.borrow_local_mut();
        // A batch owns a busy-worker token until its descendants have been
        // published. On iOS, wait for work or completion instead of spinning
        // while another worker traverses a deep hierarchy.
        while let Some(mut tasks) = queue.take_batch() {
            let _busy = BusyBatch(queue);

            for parent in tasks.drain(..) {
                // SAFETY: each task pushed to the worker queue represents an unprocessed subtree of
                // the hierarchy, guaranteeing unique access.
                #[expect(unsafe_code, reason = "Mutating disjoint entities in parallel")]
                unsafe {
                    let (_, (_, p_global_transform, _), (p_children, _)) =
                        nodes.get_unchecked(parent).unwrap();
                    propagate_descendants_unchecked(
                        parent,
                        p_global_transform,
                        p_children.unwrap(), // All entities in the queue should have children
                        nodes,
                        &mut outbox,
                        queue,
                        static_optimizations,
                        // Only affects performance. Trees deeper than this will still be fully
                        // propagated, but the work will be broken into multiple tasks. This number
                        // was chosen to be larger than any reasonable tree depth, while not being
                        // so large the function could hang on a deep hierarchy.
                        10_000,
                    );
                }
            }
            queue.publish_batches(&mut outbox);
            // BusyBatch drops after publication, even during unwinding.
        }
    }

    /// Propagate transforms from `parent` to its `children`, pushing updated child entities to the
    /// `outbox`. This function will continue propagating transforms to descendants in a depth-first
    /// traversal, while simultaneously pushing unvisited branches to the outbox, for other threads
    /// to take when idle.
    ///
    /// # Safety
    ///
    /// Callers must ensure that concurrent calls to this function are given unique `parent`
    /// entities. Calling this function concurrently with the same `parent` is unsound. This
    /// function will validate that the entity hierarchy does not contain cycles to prevent mutable
    /// aliasing during propagation, but it is unable to verify that it isn't being used to mutably
    /// alias the same entity.
    ///
    /// ## Panics
    ///
    /// Panics if the parent of a child node is not the same as the supplied `parent`. This
    /// assertion ensures that the hierarchy is acyclic, which in turn ensures that if the caller is
    /// following the supplied safety rules, multi-threaded propagation is sound.
    #[inline]
    #[expect(unsafe_code, reason = "Mutating disjoint entities in parallel")]
    unsafe fn propagate_descendants_unchecked(
        parent: Entity,
        p_global_transform: Mut<GlobalTransform>,
        p_children: &Children,
        nodes: &NodeQuery,
        outbox: &mut Vec<Entity>,
        queue: &WorkQueue,
        static_optimizations: &StaticTransformOptimizations,
        max_depth: usize,
    ) {
        // Create mutable copies of the input variables, used for iterative depth-first traversal.
        let (mut parent, mut p_global_transform, mut p_children) =
            (parent, p_global_transform, p_children);

        // See the optimization note at the end to understand why this loop is here.
        for depth in 1..=max_depth {
            // Safety: traversing the entity tree from the roots, we assert that the childof and
            // children pointers match in both directions (see assert below) to ensure the hierarchy
            // does not have any cycles. Because the hierarchy does not have cycles, we know we are
            // visiting disjoint entities in parallel, which is safe.
            #[expect(unsafe_code, reason = "Mutating disjoint entities in parallel")]
            let children_iter = unsafe {
                nodes.iter_many_unique_unsafe(UniqueEntitySlice::from_slice_unchecked(p_children))
            }
            .matched();

            let mut last_child = None;
            let new_children = children_iter.filter_map(
                |(child, (transform, mut global_transform, tree), (children, child_of))| {
                    if static_optimizations.is_enabled()
                        && !tree.is_changed()
                        && !p_global_transform.is_changed()
                    {
                        // Static scene optimization
                        return None;
                    }
                    assert_eq!(child_of.parent(), parent);

                    // Transform prop is expensive - this helps avoid updating entire subtrees if
                    // the GlobalTransform is unchanged, at the cost of an added equality check.
                    global_transform.set_if_neq(p_global_transform.mul_transform(*transform));

                    children.map(|children| {
                        // Only continue propagation if the entity has children.
                        last_child = Some((child, global_transform, children));
                        child
                    })
                },
            );
            outbox.extend(new_children);

            if depth >= max_depth || last_child.is_none() {
                break; // Don't remove anything from the outbox or send any chunks, just exit.
            }

            // Optimization: tasks should consume work locally as long as they can to avoid
            // thread synchronization for as long as possible.
            if let Some(last_child) = last_child {
                // Overwrite parent data with children, and loop to iterate through descendants.
                (parent, p_global_transform, p_children) = last_child;
                outbox.pop();

                // Send chunks during traversal. This allows sharing tasks with other threads before
                // fully completing the traversal.
                if outbox.len() >= WorkQueue::CHUNK_SIZE {
                    queue.publish_batches(outbox);
                }
            }
        }
    }

    /// Alias for a large, repeatedly used query. Queries for transform entities that have both a
    /// parent and possibly children, thus they are not roots.
    type NodeQuery<'w, 's> = Query<
        'w,
        's,
        (
            Entity,
            (
                Ref<'static, Transform>,
                Mut<'static, GlobalTransform>,
                Ref<'static, TransformTreeChanged>,
            ),
            (Option<Read<Children>>, Read<ChildOf>),
        ),
    >;

    /// A queue shared between threads for transform propagation.
    pub struct WorkQueue {
        /// A semaphore that tracks how many threads are busy doing work. Used to determine when
        /// there is no more work to do.
        busy_threads: AtomicI32,
        sender: Sender<Vec<Entity>>,
        receiver: Arc<Mutex<Receiver<Vec<Entity>>>>,
        local_queue: Parallel<Vec<Entity>>,
        // The parked path has one synchronization domain. Do not put an
        // internally synchronized MPSC channel behind another mutex.
        parked: Mutex<ParkedQueue>,
        wake: Condvar,
        park: bool,
    }

    #[derive(Default)]
    struct ParkedQueue {
        batches: std::collections::VecDeque<Vec<Entity>>,
        busy: usize,
    }

    impl ParkedQueue {
        fn publish(&mut self, outbox: &mut Vec<Entity>) -> usize {
            let mut sent = 0;
            for chunk in outbox.chunks(WorkQueue::CHUNK_SIZE) {
                self.batches.push_back(chunk.to_vec());
                sent += 1;
            }
            outbox.clear();
            sent
        }

        fn claim(&mut self) -> Option<Vec<Entity>> {
            let mut batch = self.batches.pop_front()?;
            while batch.len() < WorkQueue::CHUNK_SIZE / 2 {
                let Some(mut extra) = self.batches.pop_front() else { break; };
                batch.append(&mut extra);
            }
            self.busy += 1;
            Some(batch)
        }
    }

    struct BusyBatch<'a>(&'a WorkQueue);
    impl Drop for BusyBatch<'_> {
        fn drop(&mut self) {
            self.0.finish_batch();
        }
    }
    impl Default for WorkQueue {
        fn default() -> Self {
            let (tx, rx) = std::sync::mpsc::channel();
            Self {
                busy_threads: AtomicI32::default(),
                sender: tx,
                receiver: Arc::new(Mutex::new(rx)),
                local_queue: Default::default(),
                parked: Mutex::new(ParkedQueue::default()),
                wake: Condvar::new(),
                #[cfg(target_os = "ios")]
                park: super::platinum_park_transform_workers(),
                #[cfg(not(target_os = "ios"))]
                park: false,
            }
        }
    }
    impl WorkQueue {
        const CHUNK_SIZE: usize = 512;

        fn take_batch(&self) -> Option<Vec<Entity>> {
            if self.park {
                let mut state = self.parked.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(tasks) = state.claim() {
                        return Some(tasks);
                    }
                    if state.busy == 0 {
                        return None;
                    }
                    // Work and completion share the condition predicate.
                    // A spurious wake simply repeats the predicate check.
                    #[cfg(target_os = "ios")]
                    super::PLATINUM_TRANSFORM_PARKS.fetch_add(1, Ordering::Relaxed);
                    state = self.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            }

            let mut empty_spins = 0u32;
            loop {
                let Ok(rx) = self.receiver.try_lock() else {
                    core::hint::spin_loop();
                    continue;
                };
                if let Some(tasks) = self.take_locked(&rx) {
                    return Some(tasks);
                }
                if self.busy_threads.load(Ordering::Relaxed) == 0 {
                    return None;
                }
                drop(rx);
                empty_spins += 1;
                if empty_spins < 32 {
                    core::hint::spin_loop();
                } else {
                    std::thread::yield_now();
                }
            }
        }

        // Called only while holding the receiver mutex. Claim the batch
        // before releasing the mutex, preserving termination semantics.
        fn take_locked(&self, rx: &Receiver<Vec<Entity>>) -> Option<Vec<Entity>> {
            let mut tasks = rx.try_iter().find(|batch| !batch.is_empty())?;
            while tasks.len() < Self::CHUNK_SIZE / 2 {
                let Some(mut extra) = rx.try_iter().next() else { break; };
                tasks.append(&mut extra);
            }
            self.busy_threads.fetch_add(1, Ordering::Relaxed);
            Some(tasks)
        }

        fn finish_batch(&self) {
            if self.park {
                let last = {
                    let mut state = self.parked.lock().unwrap_or_else(|e| e.into_inner());
                    debug_assert!(state.busy > 0);
                    state.busy -= 1;
                    state.busy == 0
                };
                // Release the mutex before waking workers so they can
                // immediately check the predicate without lock contention.
                if last { self.wake.notify_all(); }
            } else {
                self.busy_threads.fetch_sub(1, Ordering::Relaxed);
            }
        }

        fn publish_batches(&self, outbox: &mut Vec<Entity>) -> usize {
            if outbox.is_empty() { return 0; }
            if self.park {
                let sent = {
                    let mut state = self.parked.lock().unwrap_or_else(|e| e.into_inner());
                    state.publish(outbox)
                };
                if sent == 1 {
                    self.wake.notify_one();
                } else if sent > 1 {
                    self.wake.notify_all();
                }
                sent
            } else {
                Self::send_batches_with(&self.sender, outbox)
            }
        }

        #[inline]
        fn send_batches_with(sender: &Sender<Vec<Entity>>, outbox: &mut Vec<Entity>) -> usize {
            let mut sent = 0;
            for chunk in outbox
                .chunks(WorkQueue::CHUNK_SIZE)
                .filter(|c| !c.is_empty())
            {
                if sender.send(chunk.to_vec()).is_ok() {
                    sent += 1;
                }
            }
            outbox.clear();
            sent
        }

        #[inline]
        fn send_batches(&mut self) -> usize {
            if self.park {
                // Root traversal has completed and no traversal workers have
                // started. Exclusive access needs no mutex acquisition.
                let state = self.parked.get_mut().unwrap_or_else(|e| e.into_inner());
                let mut sent = 0;
                for outbox in self.local_queue.iter_mut() {
                    sent += state.publish(outbox);
                }
                return sent;
            }
            let Self {
                sender,
                local_queue,
                ..
            } = self;
            // Iterate over the locals to send batched tasks, avoiding the need to drain the locals
            // into a larger allocation.
            let mut sent = 0;
            for outbox in local_queue.iter_mut() {
                sent += Self::send_batches_with(sender, outbox);
            }
            sent
        }
    }

    #[cfg(test)]
    mod parking_tests {
        use super::*;

        #[test]
        fn parked_queue_tracks_claimed_and_pending_work_separately() {
            let mut state = ParkedQueue::default();
            let entity = Entity::from_bits(1);
            let mut input = alloc::vec![entity; WorkQueue::CHUNK_SIZE + 1];
            assert_eq!(state.publish(&mut input), 2);
            assert!(input.is_empty());
            assert_eq!(state.claim().unwrap().len(), WorkQueue::CHUNK_SIZE);
            assert_eq!(state.claim().unwrap().len(), 1);
            assert!(state.claim().is_none());
            assert_eq!(state.busy, 2);
            state.busy -= 2;
            assert!(state.batches.is_empty());
        }

        #[test]
        fn parked_queue_preserves_work_and_terminates_after_last_batch() {
            let queue = WorkQueue { park: true, ..Default::default() };
            let a = Entity::from_bits(1);
            let b = Entity::from_bits(2);
            let mut initial = alloc::vec![a];
            assert_eq!(queue.publish_batches(&mut initial), 1);
            assert_eq!(queue.take_batch(), Some(alloc::vec![a]));
            let (started, ready) = std::sync::mpsc::channel();
            std::thread::scope(|scope| {
                let worker = scope.spawn(|| {
                    started.send(()).unwrap();
                    let batch = queue.take_batch().unwrap();
                    queue.finish_batch();
                    assert!(queue.take_batch().is_none());
                    batch
                });
                ready.recv().unwrap();
                let mut children = alloc::vec![b];
                queue.publish_batches(&mut children);
                queue.finish_batch();
                assert_eq!(worker.join().unwrap(), alloc::vec![b]);
            });
            assert!(queue.take_batch().is_none());
        }
    }
}

#[cfg(test)]
mod test {
    use alloc::{vec, vec::Vec};
    use bevy_app::prelude::*;
    use bevy_ecs::world::CommandQueue;
    use bevy_math::{vec3, Vec3};
    use bevy_tasks::{ComputeTaskPool, TaskPool};

    use crate::systems::*;

    #[test]
    fn correct_parent_removed() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::default();
        let offset_global_transform =
            |offset| GlobalTransform::from(Transform::from_xyz(offset, offset, offset));
        let offset_transform = |offset| Transform::from_xyz(offset, offset, offset);

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        let mut command_queue = CommandQueue::default();
        let mut commands = Commands::new(&mut command_queue, &world);
        let root = commands.spawn(offset_transform(3.3)).id();
        let parent = commands.spawn(offset_transform(4.4)).id();
        let child = commands.spawn(offset_transform(5.5)).id();
        commands.entity(parent).insert(ChildOf(root));
        commands.entity(child).insert(ChildOf(parent));
        command_queue.apply(&mut world);
        schedule.run(&mut world);

        assert_eq!(
            world.get::<GlobalTransform>(parent).unwrap(),
            &offset_global_transform(4.4 + 3.3),
            "The transform systems didn't run, ie: `GlobalTransform` wasn't updated",
        );

        // Remove parent of `parent`
        let mut command_queue = CommandQueue::default();
        let mut commands = Commands::new(&mut command_queue, &world);
        commands.entity(parent).remove::<ChildOf>();
        command_queue.apply(&mut world);
        schedule.run(&mut world);

        assert_eq!(
            world.get::<GlobalTransform>(parent).unwrap(),
            &offset_global_transform(4.4),
            "The global transform of an orphaned entity wasn't updated properly",
        );

        // Remove parent of `child`
        let mut command_queue = CommandQueue::default();
        let mut commands = Commands::new(&mut command_queue, &world);
        commands.entity(child).remove::<ChildOf>();
        command_queue.apply(&mut world);
        schedule.run(&mut world);

        assert_eq!(
            world.get::<GlobalTransform>(child).unwrap(),
            &offset_global_transform(5.5),
            "The global transform of an orphaned entity wasn't updated properly",
        );
    }

    #[test]
    fn did_propagate() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::default();

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        // Root entity
        world.spawn(Transform::from_xyz(1.0, 0.0, 0.0));

        let mut children = Vec::new();
        world
            .spawn(Transform::from_xyz(1.0, 0.0, 0.0))
            .with_children(|parent| {
                children.push(parent.spawn(Transform::from_xyz(0.0, 2.0, 0.)).id());
                children.push(parent.spawn(Transform::from_xyz(0.0, 0.0, 3.)).id());
            });
        schedule.run(&mut world);

        assert_eq!(
            *world.get::<GlobalTransform>(children[0]).unwrap(),
            GlobalTransform::from_xyz(1.0, 0.0, 0.0) * Transform::from_xyz(0.0, 2.0, 0.0)
        );

        assert_eq!(
            *world.get::<GlobalTransform>(children[1]).unwrap(),
            GlobalTransform::from_xyz(1.0, 0.0, 0.0) * Transform::from_xyz(0.0, 0.0, 3.0)
        );
    }

    #[test]
    fn did_propagate_command_buffer() {
        let mut world = World::default();

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        // Root entity
        let mut queue = CommandQueue::default();
        let mut commands = Commands::new(&mut queue, &world);
        let mut children = Vec::new();
        commands
            .spawn(Transform::from_xyz(1.0, 0.0, 0.0))
            .with_children(|parent| {
                children.push(parent.spawn(Transform::from_xyz(0.0, 2.0, 0.0)).id());
                children.push(parent.spawn(Transform::from_xyz(0.0, 0.0, 3.0)).id());
            });
        queue.apply(&mut world);
        schedule.run(&mut world);

        assert_eq!(
            *world.get::<GlobalTransform>(children[0]).unwrap(),
            GlobalTransform::from_xyz(1.0, 0.0, 0.0) * Transform::from_xyz(0.0, 2.0, 0.0)
        );

        assert_eq!(
            *world.get::<GlobalTransform>(children[1]).unwrap(),
            GlobalTransform::from_xyz(1.0, 0.0, 0.0) * Transform::from_xyz(0.0, 0.0, 3.0)
        );
    }

    #[test]
    fn correct_children() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::default();

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        // Add parent entities
        let mut children = Vec::new();
        let parent = {
            let mut command_queue = CommandQueue::default();
            let mut commands = Commands::new(&mut command_queue, &world);
            let parent = commands.spawn(Transform::from_xyz(1.0, 0.0, 0.0)).id();
            commands.entity(parent).with_children(|parent| {
                children.push(parent.spawn(Transform::from_xyz(0.0, 2.0, 0.0)).id());
                children.push(parent.spawn(Transform::from_xyz(0.0, 3.0, 0.0)).id());
            });
            command_queue.apply(&mut world);
            schedule.run(&mut world);
            parent
        };

        assert_eq!(
            world
                .get::<Children>(parent)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            children,
        );

        // Parent `e1` to `e2`.
        {
            let mut command_queue = CommandQueue::default();
            let mut commands = Commands::new(&mut command_queue, &world);
            commands.entity(children[1]).add_child(children[0]);
            command_queue.apply(&mut world);
            schedule.run(&mut world);
        }

        assert_eq!(
            world
                .get::<Children>(parent)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            vec![children[1]]
        );

        assert_eq!(
            world
                .get::<Children>(children[1])
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            vec![children[0]]
        );

        assert!(world.despawn(children[0]));

        schedule.run(&mut world);

        assert_eq!(
            world
                .get::<Children>(parent)
                .unwrap()
                .iter()
                .collect::<Vec<_>>(),
            vec![children[1]]
        );
    }

    #[test]
    fn correct_transforms_when_no_children() {
        let mut app = App::new();
        ComputeTaskPool::get_or_init(TaskPool::default);

        app.add_systems(
            Update,
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        )
        .insert_resource(StaticTransformOptimizations::default());

        let translation = vec3(1.0, 0.0, 0.0);

        // These will be overwritten.
        let mut child = Entity::from_raw_u32(0).unwrap();
        let mut grandchild = Entity::from_raw_u32(1).unwrap();
        let parent = app
            .world_mut()
            .spawn(Transform::from_translation(translation))
            .with_children(|builder| {
                child = builder
                    .spawn(Transform::IDENTITY)
                    .with_children(|builder| {
                        grandchild = builder.spawn(Transform::IDENTITY).id();
                    })
                    .id();
            })
            .id();

        app.update();

        // check the `Children` structure is spawned
        assert_eq!(&**app.world().get::<Children>(parent).unwrap(), &[child]);
        assert_eq!(
            &**app.world().get::<Children>(child).unwrap(),
            &[grandchild]
        );
        // Note that at this point, the `GlobalTransform`s will not have updated yet, due to
        // `Commands` delay
        app.update();

        let mut state = app.world_mut().query::<&GlobalTransform>();
        for global in state.iter(app.world()) {
            assert_eq!(global, &GlobalTransform::from_translation(translation));
        }
    }

    #[test]
    #[should_panic]
    fn panic_when_hierarchy_cycle() {
        ComputeTaskPool::get_or_init(TaskPool::default);
        // We cannot directly edit ChildOf and Children, so we use a temp world to break the
        // hierarchy's invariants.
        let mut temp = World::new();
        let mut app = App::new();

        app.add_systems(
            Update,
            // It is unsound for this unsafe system to encounter a cycle without panicking. This
            // requirement only applies to systems with unsafe parallel traversal that result in
            // aliased mutability during a cycle.
            propagate_parent_transforms,
        );

        fn setup_world(world: &mut World) -> (Entity, Entity) {
            let mut grandchild = Entity::from_raw_u32(0).unwrap();
            let child = world
                .spawn(Transform::IDENTITY)
                .with_children(|builder| {
                    grandchild = builder.spawn(Transform::IDENTITY).id();
                })
                .id();
            (child, grandchild)
        }

        let (temp_child, temp_grandchild) = setup_world(&mut temp);
        let (child, grandchild) = setup_world(app.world_mut());

        assert_eq!(temp_child, child);
        assert_eq!(temp_grandchild, grandchild);

        app.world_mut()
            .spawn(Transform::IDENTITY)
            .add_children(&[child]);

        let mut child_entity = app.world_mut().entity_mut(child);

        let mut grandchild_entity = temp.entity_mut(grandchild);

        #[expect(
            unsafe_code,
            reason = "ChildOf is not mutable but this is for a test to produce a scenario that cannot happen"
        )]
        // SAFETY: ChildOf is not mutable but this is for a test to produce a scenario that
        // cannot happen
        let mut a = unsafe { child_entity.get_mut_assume_mutable::<ChildOf>().unwrap() };

        #[expect(
            unsafe_code,
            reason = "ChildOf is not mutable but this is for a test to produce a scenario that cannot happen"
        )]
        // SAFETY: ChildOf is not mutable but this is for a test to produce a scenario that
        // cannot happen
        let mut b = unsafe {
            grandchild_entity
                .get_mut_assume_mutable::<ChildOf>()
                .unwrap()
        };

        core::mem::swap(a.as_mut(), b.as_mut());

        app.update();
    }

    #[test]
    fn global_transform_should_not_be_overwritten_after_reparenting() {
        let translation = Vec3::ONE;
        let mut world = World::new();

        // Create transform propagation schedule
        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                propagate_parent_transforms,
                sync_simple_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        // Spawn a `Transform` entity with a local translation of `Vec3::ONE`
        let mut spawn_transform_bundle =
            || world.spawn(Transform::from_translation(translation)).id();

        // Spawn parent and child with identical transform bundles
        let parent = spawn_transform_bundle();
        let child = spawn_transform_bundle();
        world.entity_mut(parent).add_child(child);

        // Run schedule to propagate transforms
        schedule.run(&mut world);

        // Child should be positioned relative to its parent
        let parent_global_transform = *world.entity(parent).get::<GlobalTransform>().unwrap();
        let child_global_transform = *world.entity(child).get::<GlobalTransform>().unwrap();
        assert!(parent_global_transform
            .translation()
            .abs_diff_eq(translation, 0.1));
        assert!(child_global_transform
            .translation()
            .abs_diff_eq(2. * translation, 0.1));

        // Reparent child
        world.entity_mut(child).remove::<ChildOf>();
        world.entity_mut(parent).add_child(child);

        // Run schedule to propagate transforms
        schedule.run(&mut world);

        // Translations should be unchanged after update
        assert_eq!(
            parent_global_transform,
            *world.entity(parent).get::<GlobalTransform>().unwrap()
        );
        assert_eq!(
            child_global_transform,
            *world.entity(child).get::<GlobalTransform>().unwrap()
        );
    }

    // Regression test for https://github.com/bevyengine/bevy/issues/25416
    #[test]
    fn did_propagate_after_entity_index_reuse() {
        // Enough same-frame removals to flush full chunks of stale entity IDs through
        // `mark_dirty_trees` before the live replacements are processed.
        const ROOT_COUNT: usize = 256;
        const CHILDREN_PER_ROOT: usize = 8;

        ComputeTaskPool::get_or_init(TaskPool::default);
        let mut world = World::default();

        let mut schedule = Schedule::default();
        schedule.add_systems(
            (
                mark_dirty_trees,
                sync_simple_transforms,
                propagate_parent_transforms,
            )
                .chain(),
        );
        world.insert_resource(StaticTransformOptimizations::default());

        let roots: Vec<Entity> = (0..ROOT_COUNT)
            .map(|i| {
                world
                    .spawn(Transform::from_xyz(10.0 + i as f32, 0.0, 0.0))
                    .id()
            })
            .collect();
        let spawn_children = |world: &mut World| {
            for &root in &roots {
                for slot in 0..CHILDREN_PER_ROOT {
                    world.spawn((
                        Transform::from_xyz(0.0, 1.0 + slot as f32, 0.0),
                        ChildOf(root),
                    ));
                }
            }
        };
        spawn_children(&mut world);
        schedule.run(&mut world);

        // Despawn every child and spawn replacements in the same frame, reusing the freed
        // entity indices.
        let stale: Vec<Entity> = roots
            .iter()
            .flat_map(|&root| world.get::<Children>(root).unwrap().iter())
            .collect();
        for child in stale {
            world.despawn(child);
        }
        spawn_children(&mut world);
        schedule.run(&mut world);

        let mut children = world.query::<(&Transform, &GlobalTransform, &ChildOf)>();
        for (transform, global_transform, child_of) in children.iter(&world) {
            let root_transform = world.get::<Transform>(child_of.parent()).unwrap();
            assert_eq!(
                global_transform,
                &(GlobalTransform::from(*root_transform) * *transform),
                "respawned child kept a stale GlobalTransform",
            );
        }
    }
}
