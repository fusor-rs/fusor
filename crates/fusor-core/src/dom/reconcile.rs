use std::{cmp::Ordering, ops::Range};

/// The previous position of a row that was just rendered and is not yet in
/// the list. Such a row is never stationary: it always needs an insertion.
pub(super) const NEW: usize = usize::MAX;

/// Mark the rows that can stay where they are while the others move.
///
/// `positions[i]` is the previous index of the row now at `i`, or [`NEW`].
/// Positions are distinct. The result marks one longest strictly increasing
/// run of previous positions: those rows are already in relative order, so
/// each unmarked row needs exactly one move or insertion. When several runs
/// are equally long, which one is marked is unspecified.
#[inline(never)]
pub(super) fn stationary(positions: &[usize]) -> Vec<bool> {
    let mut sorted = true;
    let mut last = 0usize;
    let mut has_last = false;
    for &position in positions {
        if position == NEW {
            continue;
        }
        if has_last && last >= position {
            sorted = false;
            break;
        }
        last = position;
        has_last = true;
    }
    let mut stationary = vec![false; positions.len()];
    if sorted {
        for (slot, &position) in stationary.iter_mut().zip(positions) {
            *slot = position != NEW;
        }
        return stationary;
    }
    // Patience sorting in O(n log n). `tails[k]` is the row that ends the
    // increasing run of length k + 1 with the smallest last position so far;
    // `predecessor[row]` is the row before it in the best run ending at `row`.
    let mut tails: Vec<usize> = Vec::new();
    let mut predecessor: Vec<usize> = vec![NEW; positions.len()];
    for (row, &position) in positions.iter().enumerate() {
        if position == NEW {
            continue;
        }
        // Rows mostly keep their relative order: extending the longest run
        // needs no search, which keeps a few moves among many rows linear.
        let extends = tails.last().is_none_or(|&tail| positions[tail] < position);
        let length = if extends {
            tails.len()
        } else {
            tails.partition_point(|&tail| positions[tail] < position)
        };
        if length > 0 {
            predecessor[row] = tails[length - 1];
        }
        if length == tails.len() {
            tails.push(row);
        } else {
            tails[length] = row;
        }
    }
    let mut cursor = tails.last().copied().unwrap_or(NEW);
    while cursor != NEW {
        stationary[cursor] = true;
        cursor = predecessor[cursor];
    }
    stationary
}

/// Initialize positions for matching ends, leaving both middle ranges unresolved.
#[cfg(test)]
fn matching_edges<K: PartialEq>(
    previous: &[K],
    next: &[K],
) -> (Vec<usize>, Range<usize>, Range<usize>) {
    let (old, new) = (previous.len(), next.len());
    let prefix = previous
        .iter()
        .zip(next)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = previous[prefix..]
        .iter()
        .rev()
        .zip(next[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let mut positions = vec![NEW; new];
    for (index, position) in positions.iter_mut().enumerate().take(prefix) {
        *position = index;
    }
    for offset in 1..=suffix {
        positions[new - offset] = old - offset;
    }
    (positions, prefix..old - suffix, prefix..new - suffix)
}

/// The index of each `next` key in `previous`, or [`NEW`]. `previous` holds
/// distinct keys. Keys that keep their index, including an unchanged prefix
/// and suffix, match without a search; the remaining previous keys are looked
/// up among the next keys.
#[cfg(test)]
pub(super) fn previous_positions<K: Ord>(previous: &[K], next: &SortedKeys<'_, K>) -> Vec<usize> {
    let keys = next.all;
    let (mut positions, previous_middle, next_middle) = matching_edges(previous, keys);
    let kept = |index: usize| {
        next_middle.contains(&index)
            && previous_middle.contains(&index)
            && previous[index] == keys[index]
    };
    let mut unmatched = next_middle.len();
    for index in next_middle.clone().filter(|&index| kept(index)) {
        positions[index] = index;
        unmatched -= 1;
    }
    if unmatched > 0 {
        for index in previous_middle.clone().filter(|&index| !kept(index)) {
            if let Some(found) = next.index_of(&previous[index]) {
                positions[found] = index;
            }
        }
    }
    positions
}

/// Unmatched keys that small-edit planning resolves directly. Beyond this,
/// sorting every key is cheaper than the per-key work.
const SMALL_EDIT: usize = 32;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct EditPlan {
    pub positions: Vec<usize>,
    pub removed: Vec<usize>,
}

trait KeyCompare {
    fn prev_len(&self) -> usize;
    fn next_len(&self) -> usize;
    fn cmp_next(&self, a: usize, b: usize) -> Ordering;
    fn cmp_next_prev(&self, next: usize, prev: usize) -> Ordering;
    fn prev_contains_next(&self, next: usize) -> bool;
}

/// Plan a keyed list transition from `previous` (distinct keys) to `next`.
/// Returns `Err(())` when `next` contains duplicate keys.
pub(super) fn plan<K: Ord>(previous: &[K], next: &[K]) -> Result<EditPlan, ()> {
    struct SliceKeys<'a, K>(&'a [K], &'a [K]);
    impl<K: Ord> KeyCompare for SliceKeys<'_, K> {
        fn prev_len(&self) -> usize {
            self.0.len()
        }
        fn next_len(&self) -> usize {
            self.1.len()
        }
        fn cmp_next(&self, a: usize, b: usize) -> Ordering {
            self.1[a].cmp(&self.1[b])
        }
        fn cmp_next_prev(&self, next: usize, prev: usize) -> Ordering {
            self.1[next].cmp(&self.0[prev])
        }
        fn prev_contains_next(&self, next: usize) -> bool {
            self.0.contains(&self.1[next])
        }
    }
    plan_with(&SliceKeys(previous, next))
}

fn has_duplicate(indices: &[usize], keys: &dyn KeyCompare) -> bool {
    indices
        .windows(2)
        .any(|pair| keys.cmp_next(pair[0], pair[1]) == Ordering::Equal)
}

fn find_prev(indices: &[usize], prev: usize, keys: &dyn KeyCompare) -> Option<usize> {
    indices
        .binary_search_by(|&next| keys.cmp_next_prev(next, prev))
        .ok()
}

#[inline(never)]
fn plan_with(keys: &dyn KeyCompare) -> Result<EditPlan, ()> {
    let (old, new) = (keys.prev_len(), keys.next_len());
    let mut prefix = 0;
    while prefix < old && prefix < new && keys.cmp_next_prev(prefix, prefix) == Ordering::Equal {
        prefix += 1;
    }
    let mut suffix = 0;
    let rem_old = old - prefix;
    let rem_new = new - prefix;
    while suffix < rem_old
        && suffix < rem_new
        && keys.cmp_next_prev(new - 1 - suffix, old - 1 - suffix) == Ordering::Equal
    {
        suffix += 1;
    }
    let mut positions = vec![NEW; new];
    for (index, position) in positions.iter_mut().enumerate().take(prefix) {
        *position = index;
    }
    for offset in 1..=suffix {
        positions[new - offset] = old - offset;
    }
    let prev_middle = prefix..old - suffix;
    let next_middle = prefix..new - suffix;
    if prev_middle.is_empty() && next_middle.is_empty() {
        return Ok(EditPlan {
            positions,
            removed: Vec::new(),
        });
    }
    if let Some(result) = plan_small_middle(&mut positions, &prev_middle, &next_middle, keys) {
        return result.map(|removed| EditPlan { positions, removed });
    }
    let mut indices: Vec<usize> = (0..new).collect();
    sort_indices(&mut indices, &mut |a, b| {
        keys.cmp_next(a, b) == Ordering::Less
    });
    if has_duplicate(&indices, keys) {
        return Err(());
    }
    let mut removed = Vec::new();
    for index in prev_middle {
        if next_middle.contains(&index) && keys.cmp_next_prev(index, index) == Ordering::Equal {
            positions[index] = index;
            continue;
        }
        match find_prev(&indices, index, keys) {
            Some(slot) => positions[indices[slot]] = index,
            None => removed.push(index),
        }
    }
    Ok(EditPlan { positions, removed })
}

#[inline(never)]
fn plan_small_middle(
    positions: &mut [usize],
    prev_middle: &Range<usize>,
    next_middle: &Range<usize>,
    keys: &dyn KeyCompare,
) -> Option<Result<Vec<usize>, ()>> {
    let mut unmatched_buf = [0usize; SMALL_EDIT];
    let mut unmatched_len = 0usize;
    for index in next_middle.clone() {
        if prev_middle.contains(&index) && keys.cmp_next_prev(index, index) == Ordering::Equal {
            positions[index] = index;
        } else if unmatched_len == SMALL_EDIT {
            return None;
        } else {
            unmatched_buf[unmatched_len] = index;
            unmatched_len += 1;
        }
    }
    let mut gone_buf = [0usize; SMALL_EDIT];
    let mut gone_len = 0usize;
    for index in prev_middle.clone() {
        if !(next_middle.contains(&index) && keys.cmp_next_prev(index, index) == Ordering::Equal) {
            if gone_len == SMALL_EDIT {
                return None;
            }
            gone_buf[gone_len] = index;
            gone_len += 1;
        }
    }
    let unmatched = &mut unmatched_buf[..unmatched_len];
    if unmatched.len() > 1 {
        sort_indices(unmatched, &mut |a, b| keys.cmp_next(a, b) == Ordering::Less);
        if has_duplicate(unmatched, keys) {
            return Some(Err(()));
        }
    }
    let mut removed = Vec::new();
    for &index in &gone_buf[..gone_len] {
        match find_prev(unmatched, index, keys) {
            Some(slot) => positions[unmatched[slot]] = index,
            None => removed.push(index),
        }
    }
    for &index in unmatched.iter() {
        if positions[index] == NEW && keys.prev_contains_next(index) {
            return Some(Err(()));
        }
    }
    Some(Ok(removed))
}

#[cfg(test)]
pub(super) fn small_edit<K: Ord>(
    previous: &[K],
    next: &[K],
    known: impl Fn(&K) -> bool,
) -> Option<Result<EditPlan, ()>> {
    let (mut positions, prev_middle, next_middle) = matching_edges(previous, next);
    struct TestKeys<'a, K, F>(&'a [K], &'a [K], F);
    impl<K: Ord, F: Fn(&K) -> bool> KeyCompare for TestKeys<'_, K, F> {
        fn prev_len(&self) -> usize {
            self.0.len()
        }
        fn next_len(&self) -> usize {
            self.1.len()
        }
        fn cmp_next(&self, a: usize, b: usize) -> Ordering {
            self.1[a].cmp(&self.1[b])
        }
        fn cmp_next_prev(&self, next: usize, prev: usize) -> Ordering {
            self.1[next].cmp(&self.0[prev])
        }
        fn prev_contains_next(&self, next: usize) -> bool {
            (self.2)(&self.1[next])
        }
    }
    let result = plan_small_middle(
        &mut positions,
        &prev_middle,
        &next_middle,
        &TestKeys(previous, next, known),
    )?;
    Some(result.map(|removed| EditPlan { positions, removed }))
}

/// Compact O(n log n) in-place heapsort. Avoids instantiating std's driftsort
/// (~6 KB per key type) in Wasm binaries.
pub(super) fn sort_by<T>(items: &mut [T], mut less: impl FnMut(&T, &T) -> bool) {
    let len = items.len();
    if len < 2 {
        return;
    }
    let sift =
        |items: &mut [T], mut root: usize, end: usize, less: &mut dyn FnMut(&T, &T) -> bool| {
            loop {
                let mut child = root * 2 + 1;
                if child >= end {
                    break;
                }
                if child + 1 < end && less(&items[child], &items[child + 1]) {
                    child += 1;
                }
                if !less(&items[root], &items[child]) {
                    break;
                }
                items.swap(root, child);
                root = child;
            }
        };
    for start in (0..len / 2).rev() {
        sift(items, start, len, &mut less);
    }
    for end in (1..len).rev() {
        items.swap(0, end);
        sift(items, 0, end, &mut less);
    }
}

/// Non-generic O(n log n) heapsort for index slices, shared across all key types.
#[inline(never)]
pub(super) fn sort_indices(indices: &mut [usize], less: &mut dyn FnMut(usize, usize) -> bool) {
    sort_by(indices, |&a, &b| less(a, b));
}

/// Borrowed uniqueness validation and membership lookup for arbitrary `Ord` keys.
/// Input order remains in the caller's original key vector.
pub(super) struct SortedKeys<'a, K> {
    all: &'a [K],
    indices: Vec<usize>,
    #[cfg(test)]
    next: usize,
}

impl<'a, K: Ord> SortedKeys<'a, K> {
    pub(super) fn new(keys: &'a [K]) -> Option<Self> {
        let mut indices: Vec<usize> = (0..keys.len()).collect();
        sort_indices(&mut indices, &mut |a, b| keys[a] < keys[b]);
        if indices
            .windows(2)
            .any(|pair| keys[pair[0]] == keys[pair[1]])
        {
            return None;
        }
        Some(Self {
            all: keys,
            indices,
            #[cfg(test)]
            next: 0,
        })
    }

    pub(super) fn contains(&self, key: &K) -> bool {
        self.index_of(key).is_some()
    }

    /// The index of `key` among the validated keys.
    pub(super) fn index_of(&self, key: &K) -> Option<usize> {
        let slot = self
            .indices
            .binary_search_by(|&index| self.all[index].cmp(key))
            .ok()?;
        Some(self.indices[slot])
    }

    /// Queries must follow the same ascending order as BTreeMap::retain.
    #[cfg(test)]
    pub(super) fn contains_next(&mut self, key: &K) -> bool {
        while let Some(&index) = self.indices.get(self.next) {
            match self.all[index].cmp(key) {
                std::cmp::Ordering::Less => self.next += 1,
                std::cmp::Ordering::Equal => return true,
                std::cmp::Ordering::Greater => return false,
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorted_membership_matches_ordered_set_for_arbitrary_non_hash_keys() {
        use std::collections::{BTreeMap, BTreeSet};
        #[derive(Eq, PartialEq, Debug)]
        struct Key(i16);
        impl Ord for Key {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                other.0.cmp(&self.0)
            }
        }
        impl PartialOrd for Key {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        for existing in 0_u32..128 {
            for wanted in 0_u32..128 {
                let keys: Vec<_> = [3, 0, 6, 2, 5, 1, 4]
                    .into_iter()
                    .filter(|i| wanted & (1 << i) != 0)
                    .map(Key)
                    .collect();
                let oracle: BTreeSet<_> = keys.iter().collect();
                let mut membership = SortedKeys::new(&keys).unwrap();
                let mut rows: BTreeMap<_, _> = (0..7)
                    .filter(|i| existing & (1 << i) != 0)
                    .map(|i| (Key(i), ()))
                    .collect();
                let mut removed = Vec::new();
                rows.retain(|key, _| {
                    let keep = membership.contains_next(key);
                    assert_eq!(keep, oracle.contains(key));
                    if !keep {
                        removed.push(key.0);
                    }
                    keep
                });
                assert!(removed.windows(2).all(|pair| pair[0] > pair[1]));
            }
        }
        assert!(SortedKeys::new(&[Key(5), Key(1), Key(5)]).is_none());
    }

    /// The length of the longest strictly increasing run of existing rows,
    /// by trying every subsequence.
    fn longest(positions: &[usize]) -> usize {
        (0..1usize << positions.len())
            .filter_map(|mask| {
                let run: Vec<_> = (0..positions.len())
                    .filter(|&row| mask & (1 << row) != 0)
                    .map(|row| positions[row])
                    .collect();
                let valid = run.iter().all(|&position| position != NEW)
                    && run.windows(2).all(|pair| pair[0] < pair[1]);
                valid.then_some(run.len())
            })
            .max()
            .unwrap()
    }

    fn check(positions: &[usize]) {
        let kept: Vec<_> = positions
            .iter()
            .zip(stationary(positions))
            .filter_map(|(&position, keep)| keep.then_some(position))
            .collect();
        assert!(!kept.contains(&NEW), "{positions:?}");
        assert!(
            kept.windows(2).all(|pair| pair[0] < pair[1]),
            "{positions:?}"
        );
        assert_eq!(kept.len(), longest(positions), "{positions:?}");
    }

    fn permutations(values: &mut [usize], offset: usize, visit: &mut impl FnMut(&[usize])) {
        if offset == values.len() {
            return visit(values);
        }
        for index in offset..values.len() {
            values.swap(offset, index);
            permutations(values, offset + 1, visit);
            values.swap(offset, index);
        }
    }

    #[test]
    fn every_small_reorder_moves_the_fewest_rows() {
        for size in 0..=6 {
            permutations(&mut (0..size).collect::<Vec<_>>(), 0, &mut |order| {
                check(order);
                // A new row can arrive anywhere in the list.
                for at in 0..=order.len() {
                    let mut inserted = order.to_vec();
                    inserted.insert(at, NEW);
                    check(&inserted);
                }
            });
        }
    }

    fn positions<K: Ord>(previous: &[K], next: &[K]) -> Vec<usize> {
        previous_positions(previous, &SortedKeys::new(next).unwrap())
    }

    fn oracle(previous: &[u8], next: &[u8]) -> Vec<usize> {
        next.iter()
            .map(|key| previous.iter().position(|old| old == key).unwrap_or(NEW))
            .collect()
    }

    fn distinct_lists() -> Vec<Vec<u8>> {
        let mut lists: Vec<Vec<u8>> = Vec::new();
        for size in 0..=5 {
            permutations(&mut (0..size).collect::<Vec<_>>(), 0, &mut |order| {
                lists.push(order.iter().map(|&key| key as u8).collect());
            });
        }
        // Distinct subsets of 0..7 in several orders, including new keys.
        for mask in 0u32..128 {
            let keys: Vec<u8> = (0..7).filter(|bit| mask & (1 << bit) != 0).collect();
            let mut reversed = keys.clone();
            reversed.reverse();
            lists.push(keys);
            lists.push(reversed);
        }
        lists
    }

    #[test]
    fn previous_positions_match_a_full_search_for_every_small_change() {
        let lists = distinct_lists();
        for previous in &lists {
            for next in &lists {
                assert_eq!(
                    positions(previous, next),
                    oracle(previous, next),
                    "{previous:?} -> {next:?}"
                );
            }
        }
        let long: Vec<u16> = (0..1000).collect();
        let mut swapped = long.clone();
        swapped.swap(1, 998);
        let mut inserted = long.clone();
        inserted.insert(500, 1000);
        for next in [
            swapped,
            inserted,
            long[..400].to_vec(),
            long.iter().rev().copied().collect(),
        ] {
            let expected: Vec<usize> = next
                .iter()
                .map(|key| long.iter().position(|old| old == key).unwrap_or(NEW))
                .collect();
            assert_eq!(positions(&long, &next), expected);
        }
    }

    #[test]
    fn small_edits_match_a_full_search_and_reject_every_duplicate() {
        let lists = distinct_lists();
        // Every list with one existing key repeated at every position.
        let mut duplicated = Vec::new();
        for list in lists.iter().filter(|list| list.len() <= 4) {
            for &key in list {
                for at in 0..=list.len() {
                    let mut copy = list.clone();
                    copy.insert(at, key);
                    duplicated.push(copy);
                }
            }
        }
        for previous in &lists {
            for next in lists.iter().chain(&duplicated) {
                assert_small_edit(previous, next);
            }
        }
    }

    fn assert_small_edit(previous: &[u8], next: &[u8]) {
        let distinct = |list: &[u8]| {
            let mut sorted = list.to_vec();
            sorted.sort();
            sorted.windows(2).all(|pair| pair[0] != pair[1])
        };
        match small_edit(previous, next, |key| previous.contains(key)) {
            // The sorted path then validates every key.
            None => assert!(next.len() + previous.len() > SMALL_EDIT),
            Some(Err(())) => assert!(!distinct(next), "{previous:?} -> {next:?}"),
            Some(Ok(EditPlan {
                positions,
                mut removed,
            })) => {
                assert!(distinct(next), "{previous:?} -> {next:?}");
                assert_eq!(
                    positions,
                    oracle(previous, next),
                    "{previous:?} -> {next:?}"
                );
                removed.sort();
                let gone: Vec<usize> = (0..previous.len())
                    .filter(|&index| !next.contains(&previous[index]))
                    .collect();
                assert_eq!(removed, gone, "{previous:?} -> {next:?}");
            }
        }
    }

    #[test]
    fn long_lists_preserve_sparse_moves_and_reject_duplicates_and_reversal() {
        let long: Vec<u16> = (0..1000).collect();
        let mut swapped = long.clone();
        swapped.swap(1, 998);
        let mut inserted = long.clone();
        inserted.insert(500, 1000);
        let mut deleted = long.clone();
        deleted.remove(500);
        let mut repeated = long.clone();
        repeated.insert(500, 7);
        for (next, gone) in [(swapped, vec![]), (inserted, vec![]), (deleted, vec![500])] {
            let EditPlan { positions, removed } =
                small_edit(&long, &next, |key| long.contains(key))
                    .expect("small edit")
                    .expect("distinct keys");
            let expected: Vec<usize> = next
                .iter()
                .map(|key| long.iter().position(|old| old == key).unwrap_or(NEW))
                .collect();
            assert_eq!(positions, expected);
            assert_eq!(removed, gone);
        }
        assert_eq!(
            small_edit(&long, &repeated, |key| long.contains(key)),
            Some(Err(()))
        );
        let reversed: Vec<u16> = long.iter().rev().copied().collect();
        assert_eq!(small_edit(&long, &reversed, |key| long.contains(key)), None);
    }

    #[test]
    fn insertions_are_never_stationary_and_deletion_gaps_do_not_move_survivors() {
        assert_eq!(stationary(&[0, NEW, 3, 7]), [true, false, true, true]);
        assert_eq!(stationary(&[NEW; 3]), [false; 3]);
    }

    #[test]
    fn plan_matches_oracle_across_small_large_and_duplicate_inputs() {
        let long: Vec<u16> = (0..200).collect();
        let reversed: Vec<u16> = long.iter().rev().copied().collect();
        let EditPlan { positions, removed } = plan(&long, &reversed).expect("reversed");
        assert_eq!(positions, (0..200).rev().collect::<Vec<_>>());
        assert!(removed.is_empty());

        let half: Vec<u16> = (50..150).collect();
        let EditPlan {
            positions,
            mut removed,
        } = plan(&long, &half).expect("slice");
        assert_eq!(positions, (50..150).collect::<Vec<_>>());
        removed.sort();
        let expected_removed: Vec<usize> = (0..50).chain(150..200).collect();
        assert_eq!(removed, expected_removed);

        let mut dup = reversed.clone();
        dup[100] = dup[0];
        assert_eq!(plan(&long, &dup), Err(()));
    }
}
