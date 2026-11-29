use std::collections::HashSet;

use crate::config::Config;
use crate::models::{
    AutohackKeyBindings, BreachProtocolData, Daemon, MAX_SIZE_ESTIMATE_THRESHOLD,
    MAX_SOLUTION_PATH_LENGTH, SequencePathData,
};

const DATAMINE_1X: [Daemon; 3] = [Daemon::DatamineV1, Daemon::DatamineV2, Daemon::DatamineV3];
const DATAMINE_2X: [Daemon; 3] = [
    Daemon::BasicDatamine,
    Daemon::AdvancedDatamine,
    Daemon::ExpertDatamine,
];

const BEST_DATAMINE_SELECTIONS: &[&[usize]] = &[
    &[1, 2],
    &[0, 2],
    &[2],
    &[0, 1],
    &[1],
    &[0],
    &[],
];

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct SequenceCandidate {
    data: Vec<u8>,
    contiguous_block_indices: Vec<usize>,
}

/// Runs solver calculations, dropping unselected/low-priority daemons if needed until solvable.
pub fn force_calculate_sequence_path_data(
    config: &Config,
    breach: &BreachProtocolData,
) -> (SequencePathData, Vec<usize>) {
    let mut selected_sequence_indices: Vec<usize> = (0..breach.sequences.len()).collect();
    let mut sequence_path_data = calculate_sequence_path_data(breach, &selected_sequence_indices);

    if sequence_path_data.solution_valid {
        return (sequence_path_data, selected_sequence_indices);
    }

    log::debug!("Force calculation required");

    let is_all_datamine = is_unprioritized_datamine_set(config, breach, &DATAMINE_1X)
        || is_unprioritized_datamine_set(config, breach, &DATAMINE_2X);

    if is_all_datamine {
        log::debug!("Detected daemons to all be datamine daemons");
        let mut solved = false;
        for &selection in BEST_DATAMINE_SELECTIONS {
            selected_sequence_indices = selection.to_vec();
            sequence_path_data = calculate_sequence_path_data(breach, &selected_sequence_indices);
            if sequence_path_data.solution_valid {
                solved = true;
                break;
            }
        }
        if !solved {
            log::warn!("Forced datamine autohack couldn't find a solution");
        }
    } else {
        let initial_indices = selected_sequence_indices.clone();
        let mut solved = false;
        for daemon_index in initial_indices {
            let daemon = breach.daemons.get(daemon_index).copied().flatten();
            let should_keep = match daemon {
                Some(d) => !d.is_common() || config.daemon_priorities.contains(&d),
                None => true,
            };
            if should_keep {
                continue;
            }
            selected_sequence_indices.retain(|&idx| idx != daemon_index);
            sequence_path_data = calculate_sequence_path_data(breach, &selected_sequence_indices);
            if sequence_path_data.solution_valid {
                solved = true;
                break;
            }
        }
        if !solved {
            log::warn!("Forced autohack couldn't find a solution");
        }
    }

    (sequence_path_data, selected_sequence_indices)
}

fn is_unprioritized_datamine_set(
    config: &Config,
    breach: &BreachProtocolData,
    datamine_set: &[Daemon; 3],
) -> bool {
    let any_prioritized = config
        .daemon_priorities
        .iter()
        .any(|d| datamine_set.contains(d));
    if any_prioritized {
        return false;
    }

    let all_in_set = breach
        .daemons
        .iter()
        .all(|opt| opt.is_some_and(|d| datamine_set.contains(&d)));
    let set_covered = datamine_set
        .iter()
        .all(|d| breach.daemons.contains(&Some(*d)));

    all_in_set && set_covered
}

/// Calculates merged sequence paths and the shortest valid (or shortest invalid) matrix path.
pub fn calculate_sequence_path_data(
    breach: &BreachProtocolData,
    selected_indices: &[usize],
) -> SequencePathData {
    let mut potential_solutions: HashSet<SequenceCandidate> = HashSet::new();

    for_each_permutation(selected_indices, &mut |perm| {
        let consolidated = consolidate_permutation(perm, &breach.sequences);
        recursive_build(
            SequenceCandidate {
                data: Vec::new(),
                contiguous_block_indices: Vec::new(),
            },
            &consolidated,
            &breach.sequences,
            &mut potential_solutions,
        );
    });

    let mut sorted_solutions: Vec<SequenceCandidate> = potential_solutions.into_iter().collect();
    sorted_solutions.sort_by(|a, b| {
        a.data
            .len()
            .cmp(&b.data.len())
            .then_with(|| a.data.cmp(&b.data))
            .then_with(|| a.contiguous_block_indices.cmp(&b.contiguous_block_indices))
    });

    let mut solution_size_threshold = MAX_SOLUTION_PATH_LENGTH;
    let total_sequence_codes: usize = sorted_solutions.iter().map(|s| s.data.len()).sum();
    let size_estimate = total_sequence_codes * breach.matrix_size * breach.buffer_size;
    log::debug!("Computational size estimate: {size_estimate}");

    let computationally_complex = size_estimate > MAX_SIZE_ESTIMATE_THRESHOLD;
    if computationally_complex {
        log::warn!(
            "Computational time estimated to take too long (> {MAX_SIZE_ESTIMATE_THRESHOLD}), \
             will skip trying to find shortest invalid solution. \
             Total solutions: {}, total sequence codes: {total_sequence_codes}, \
             matrix size: {}, buffer size: {}.",
            sorted_solutions.len(),
            breach.matrix_size,
            breach.buffer_size
        );
        solution_size_threshold = breach.buffer_size;
        sorted_solutions.retain(|s| s.data.len() <= breach.buffer_size);
    }

    let mut shortest_solution_path: Option<Vec<(usize, usize)>> = None;
    let mut solution_valid = false;

    for potential_solution in &sorted_solutions {
        let mut best_for_seq: Option<Vec<(usize, usize)>> = None;
        let mut current_path = Vec::new();
        recursive_solve(
            breach,
            potential_solution,
            solution_size_threshold,
            &mut current_path,
            true,
            0,
            0,
            &mut best_for_seq,
        );

        if let Some(solution_path) = best_for_seq {
            let current_valid = solution_path.len() <= breach.buffer_size;
            let shorter_than_current_best = shortest_solution_path
                .as_ref()
                .is_none_or(|best| solution_path.len() < best.len());

            if current_valid {
                if !solution_valid || shorter_than_current_best {
                    shortest_solution_path = Some(solution_path);
                    solution_valid = true;
                    if computationally_complex {
                        break;
                    }
                }
            } else if !solution_valid && shorter_than_current_best {
                shortest_solution_path = Some(solution_path);
            }
        }
    }

    let shortest_solution = shortest_solution_path
        .as_ref()
        .map(|path| path.iter().map(|&(x, y)| breach.data[y][x]).collect());

    let all_sequence_paths = sorted_solutions.into_iter().map(|s| s.data).collect();
    let result = SequencePathData {
        all_sequence_paths,
        shortest_solution,
        shortest_solution_path,
        solution_valid,
        computationally_complex,
    };
    log::debug!("Sequence solver found sequence path data: {result:?}");
    result
}

fn for_each_permutation(items: &[usize], visit: &mut impl FnMut(&[usize])) {
    let mut current = items.to_vec();
    permute_in_place(&mut current, 0, visit);
}

fn permute_in_place(items: &mut [usize], start: usize, visit: &mut impl FnMut(&[usize])) {
    if start == items.len() {
        visit(items);
        return;
    }
    for i in start..items.len() {
        items.swap(start, i);
        permute_in_place(items, start + 1, visit);
        items.swap(start, i);
    }
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    needle.is_empty() || haystack.windows(needle.len()).any(|w| w == needle)
}

fn consolidate_permutation(permutation: &[usize], base_sequences: &[Vec<u8>]) -> Vec<usize> {
    let mut current = permutation.to_vec();
    loop {
        let mut removed_pos: Option<usize> = None;
        for (pos, &seq_idx) in current.iter().enumerate() {
            let test_seq = &base_sequences[seq_idx];
            let found_in_other = current
                .iter()
                .enumerate()
                .any(|(other_pos, &other_idx)| {
                    other_pos != pos && contains_subslice(&base_sequences[other_idx], test_seq)
                });
            if found_in_other {
                removed_pos = Some(pos);
                break;
            }
        }
        match removed_pos {
            Some(pos) => {
                current.remove(pos);
            }
            None => break,
        }
    }
    current
}

fn recursive_build(
    sequence: SequenceCandidate,
    remaining_permutation: &[usize],
    base_sequences: &[Vec<u8>],
    potential_solutions: &mut HashSet<SequenceCandidate>,
) {
    let Some((&first_idx, rest)) = remaining_permutation.split_first() else {
        potential_solutions.insert(sequence);
        return;
    };

    let other_sequence = &base_sequences[first_idx];

    if contains_subslice(&sequence.data, other_sequence) {
        if sequence.data.len() >= other_sequence.len() {
            let max_start = sequence.data.len() - other_sequence.len();
            for start_index in 0..=max_start {
                if sequence.data[start_index..].starts_with(other_sequence) {
                    let mut new_sequence = sequence.clone();
                    for it in 0..other_sequence.len() {
                        let test_block_index = start_index + 1 + it;
                        new_sequence
                            .contiguous_block_indices
                            .retain(|&idx| idx != test_block_index);
                    }
                    recursive_build(new_sequence, rest, base_sequences, potential_solutions);
                }
            }
        }
        return;
    }

    for substring_index in 1..other_sequence.len() {
        let overlap_len = other_sequence.len() - substring_index;
        let other_prefix = &other_sequence[..overlap_len];
        if sequence.data.ends_with(other_prefix) {
            let mut new_data = sequence.data.clone();
            new_data.extend_from_slice(&other_sequence[overlap_len..]);
            let new_sequence = SequenceCandidate {
                data: new_data,
                contiguous_block_indices: sequence.contiguous_block_indices.clone(),
            };
            recursive_build(new_sequence, rest, base_sequences, potential_solutions);
        }
    }

    let mut new_data = sequence.data.clone();
    let block_start = new_data.len();
    new_data.extend_from_slice(other_sequence);
    let mut new_blocks = sequence.contiguous_block_indices;
    new_blocks.push(block_start);
    recursive_build(
        SequenceCandidate {
            data: new_data,
            contiguous_block_indices: new_blocks,
        },
        rest,
        base_sequences,
        potential_solutions,
    );
}

#[allow(clippy::too_many_arguments)]
fn recursive_solve(
    breach: &BreachProtocolData,
    sequence: &SequenceCandidate,
    solution_size_threshold: usize,
    path: &mut Vec<(usize, usize)>,
    in_row: bool,
    sequence_index: usize,
    explore_count: usize,
    best_solution: &mut Option<Vec<(usize, usize)>>,
) {
    if sequence_index == sequence.data.len() {
        if best_solution
            .as_ref()
            .is_none_or(|best| path.len() < best.len())
        {
            *best_solution = Some(path.clone());
        }
        return;
    }

    if path.len() > solution_size_threshold || explore_count > 3 {
        return;
    }
    if best_solution
        .as_ref()
        .is_some_and(|best| path.len() >= best.len())
    {
        return;
    }

    let new_block = sequence.contiguous_block_indices.contains(&sequence_index);
    let target = sequence.data[sequence_index];
    let position = path.last().copied().unwrap_or((0, 0));

    let matrix_size = breach.matrix_size;
    for step in 0..matrix_size {
        let it = if in_row { step } else { matrix_size - 1 - step };
        let current = if in_row {
            (it, position.1)
        } else {
            (position.0, it)
        };
        if !path.contains(&current) {
            let progress = target == breach.data[current.1][current.0];
            if !progress && !new_block {
                continue;
            }
            path.push(current);
            recursive_solve(
                breach,
                sequence,
                solution_size_threshold,
                path,
                !in_row,
                sequence_index + usize::from(progress),
                explore_count + usize::from(!progress),
                best_solution,
            );
            path.pop();
        }
    }
}

/// Converts a matrix coordinate path into the sequence of cursor movement and activation keys,
/// skipping cells already activated earlier along the path.
pub fn build_autohack_key_sequence(
    path: &[(usize, usize)],
    kb: &AutohackKeyBindings,
) -> Vec<String> {
    let mut in_row = true;
    let mut key_sequence = Vec::new();
    let mut cursor_position: (usize, usize) = (0, 0);

    for (path_index, &coordinate) in path.iter().enumerate() {
        let delta: isize = if in_row {
            coordinate.0 as isize - cursor_position.0 as isize
        } else {
            coordinate.1 as isize - cursor_position.1 as isize
        };

        if delta != 0 {
            let key = if in_row {
                if delta > 0 { &kb.right } else { &kb.left }
            } else if delta > 0 {
                &kb.down
            } else {
                &kb.up
            };
            let check_step: isize = if delta < 0 { -1 } else { 1 };
            let mut it = check_step;
            while it != delta + check_step {
                let check = if in_row {
                    ((cursor_position.0 as isize + it) as usize, cursor_position.1)
                } else {
                    (cursor_position.0, (cursor_position.1 as isize + it) as usize)
                };
                if !path[..path_index].contains(&check) {
                    key_sequence.push(key.clone());
                }
                it += check_step;
            }
        }

        in_row = !in_row;
        cursor_position = coordinate;
        key_sequence.push(kb.activation.clone());
    }

    log::debug!("Autohacker built key sequence: {key_sequence:?}");
    key_sequence
}
