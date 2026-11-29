use cpah_rs::config::Config;
use cpah_rs::models::{AutohackKeyBindings, BreachProtocolData, Daemon};
use cpah_rs::solver::{
    build_autohack_key_sequence, calculate_sequence_path_data, force_calculate_sequence_path_data,
};

struct MatrixTestCase {
    test_id: &'static str,
    data: Vec<Vec<u8>>,
    buffer_size: usize,
    sequences: Vec<Vec<u8>>,
    expected_valid: bool,
    expected_solution_length: Option<usize>,
    expected_solution_path: Option<Vec<(usize, usize)>>,
    expected_number_of_sequence_paths: Option<usize>,
    expected_solvable: bool,
    expected_selected_indices: Option<Vec<usize>>,
    selected_sequence_indices: Option<Vec<usize>>,
    daemon_priorities: Vec<Daemon>,
    force_autohack: bool,
    daemons: Option<Vec<Option<Daemon>>>,
}

impl Default for MatrixTestCase {
    fn default() -> Self {
        Self {
            test_id: "",
            data: Vec::new(),
            buffer_size: 0,
            sequences: Vec::new(),
            expected_valid: false,
            expected_solution_length: None,
            expected_solution_path: None,
            expected_number_of_sequence_paths: None,
            expected_solvable: true,
            expected_selected_indices: None,
            selected_sequence_indices: None,
            daemon_priorities: Vec::new(),
            force_autohack: false,
            daemons: None,
        }
    }
}

impl MatrixTestCase {
    fn verify(&self) {
        let mut config = Config::default();
        config.daemon_priorities = self.daemon_priorities.clone();
        config.force_autohack = self.force_autohack;

        let daemons = match &self.daemons {
            Some(d) => d.clone(),
            None => Daemon::ALL
                .iter()
                .take(self.sequences.len())
                .copied()
                .map(Some)
                .collect(),
        };

        let breach = BreachProtocolData {
            data: self.data.clone(),
            matrix_size: self.data.len(),
            buffer_size: self.buffer_size,
            sequences: self.sequences.clone(),
            daemons,
            daemon_names: vec![String::new(); self.sequences.len()],
        };

        let (sequence_path_data, selected_sequence_indices) = if config.force_autohack {
            force_calculate_sequence_path_data(&config, &breach)
        } else {
            let indices = self
                .selected_sequence_indices
                .clone()
                .unwrap_or_else(|| (0..self.sequences.len()).collect());
            let data = calculate_sequence_path_data(&breach, &indices);
            (data, indices)
        };

        assert_eq!(
            sequence_path_data.solution_valid, self.expected_valid,
            "case '{}' failed solution_valid",
            self.test_id
        );

        if self.expected_solvable {
            let shortest_solution = sequence_path_data
                .shortest_solution
                .as_ref()
                .unwrap_or_else(|| {
                    panic!(
                        "case '{}' expected shortest_solution to be Some",
                        self.test_id
                    )
                });
            if let Some(expected_count) = self.expected_number_of_sequence_paths {
                assert_eq!(
                    sequence_path_data.all_sequence_paths.len(),
                    expected_count,
                    "case '{}' failed all_sequence_paths len",
                    self.test_id
                );
            }
            if let Some(expected_len) = self.expected_solution_length {
                assert_eq!(
                    shortest_solution.len(),
                    expected_len,
                    "case '{}' failed shortest_solution len",
                    self.test_id
                );
            }
            let shortest_path = sequence_path_data
                .shortest_solution_path
                .as_ref()
                .unwrap_or_else(|| {
                    panic!(
                        "case '{}' expected shortest_solution_path to be Some",
                        self.test_id
                    )
                });
            if let Some(expected_path) = &self.expected_solution_path {
                assert_eq!(
                    shortest_path, expected_path,
                    "case '{}' failed shortest_solution_path",
                    self.test_id
                );
            }
            if let Some(expected_indices) = &self.expected_selected_indices {
                assert_eq!(
                    &selected_sequence_indices, expected_indices,
                    "case '{}' failed selected_sequence_indices",
                    self.test_id
                );
            }
        } else {
            assert!(
                sequence_path_data.shortest_solution.is_none(),
                "case '{}' expected shortest_solution None",
                self.test_id
            );
            assert!(
                sequence_path_data.shortest_solution_path.is_none(),
                "case '{}' expected shortest_solution_path None",
                self.test_id
            );
        }
    }
}

#[test]
fn test_all_12_matrix_test_cases() {
    let cases = vec![
        MatrixTestCase {
            test_id: "Valid, 6 total nodes",
            data: vec![
                vec![0, 1, 0, 0, 0],
                vec![4, 1, 0, 3, 3],
                vec![3, 1, 3, 3, 4],
                vec![4, 1, 1, 1, 1],
                vec![4, 0, 1, 0, 0],
            ],
            buffer_size: 6,
            sequences: vec![vec![0, 1], vec![1, 3], vec![3, 4, 0]],
            expected_valid: true,
            expected_solution_length: Some(6),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Invalid, 6 total nodes",
            data: vec![
                vec![1, 0, 0, 1, 0],
                vec![0, 0, 0, 1, 3],
                vec![1, 3, 4, 1, 0],
                vec![3, 3, 1, 0, 0],
                vec![0, 0, 1, 1, 0],
            ],
            buffer_size: 5,
            sequences: vec![vec![0, 3], vec![1, 0, 0], vec![0, 0, 1]],
            expected_valid: false,
            expected_solution_length: Some(6),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Valid, 1 exploration node",
            data: vec![
                vec![0, 1, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 4, 3],
                vec![0, 2, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
            ],
            buffer_size: 5,
            sequences: vec![vec![1, 2], vec![3, 4]],
            expected_valid: true,
            expected_solution_length: Some(5),
            expected_solution_path: Some(vec![(1, 0), (1, 4), (5, 4), (5, 3), (4, 3)]),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Valid, 3 exploration nodes",
            data: vec![
                vec![0, 1, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 2, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 3, 0, 0, 0, 4],
                vec![0, 0, 0, 0, 0, 0],
            ],
            buffer_size: 7,
            sequences: vec![vec![1, 2], vec![3, 4]],
            expected_valid: true,
            expected_solution_length: Some(7),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Invalid, 3 exploration nodes",
            data: vec![
                vec![0, 4, 4, 1, 0, 3],
                vec![2, 0, 3, 0, 2, 3],
                vec![2, 0, 2, 0, 3, 2],
                vec![1, 2, 1, 0, 4, 1],
                vec![0, 4, 1, 2, 0, 3],
                vec![1, 1, 0, 0, 0, 1],
            ],
            buffer_size: 6,
            sequences: vec![vec![0, 3, 4], vec![2, 2, 0], vec![2, 3, 0]],
            expected_valid: false,
            expected_solution_length: Some(12),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Invalid, unsolvable",
            data: vec![
                vec![0, 0, 0, 0, 0, 1],
                vec![0, 0, 0, 0, 3, 2],
                vec![0, 0, 0, 4, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
            ],
            buffer_size: 20,
            sequences: vec![vec![1, 2], vec![3, 4]],
            expected_valid: false,
            expected_solvable: false,
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Valid, sequence combination and splits",
            data: vec![
                vec![1, 0, 0, 0, 0, 0],
                vec![2, 2, 0, 0, 0, 0],
                vec![0, 0, 2, 0, 0, 0],
                vec![0, 0, 3, 4, 0, 0],
                vec![0, 0, 0, 1, 0, 0],
                vec![0, 0, 0, 0, 0, 0],
            ],
            buffer_size: 8,
            sequences: vec![vec![1, 2, 2], vec![2, 3], vec![3, 4, 1]],
            expected_valid: true,
            expected_solution_length: Some(8),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Valid, selected indices",
            data: vec![
                vec![3, 1, 0, 3, 2, 1],
                vec![1, 2, 0, 1, 3, 4],
                vec![4, 2, 1, 3, 0, 2],
                vec![1, 4, 3, 1, 2, 4],
                vec![0, 0, 1, 3, 3, 3],
                vec![0, 0, 0, 1, 4, 2],
            ],
            buffer_size: 6,
            sequences: vec![vec![1, 4, 2], vec![0, 2, 4], vec![2, 4, 3, 1]],
            expected_valid: true,
            expected_solution_length: Some(6),
            selected_sequence_indices: Some(vec![0, 2]),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Invalid, unsolvable from too many solutions",
            data: vec![
                vec![3, 3, 4, 1, 1, 0],
                vec![0, 4, 1, 0, 4, 0],
                vec![4, 1, 3, 1, 2, 1],
                vec![2, 4, 0, 0, 3, 1],
                vec![3, 2, 2, 2, 1, 3],
                vec![2, 2, 4, 3, 3, 2],
            ],
            buffer_size: 6,
            sequences: vec![
                vec![1, 0, 0],
                vec![2, 1, 1, 1],
                vec![1, 2, 3],
                vec![1, 2, 2],
                vec![1, 3],
            ],
            expected_valid: false,
            expected_solvable: false,
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Valid, sequence path permutation consolidation",
            data: vec![
                vec![1, 0, 2, 0, 3, 2],
                vec![2, 0, 1, 0, 0, 1],
                vec![0, 0, 3, 4, 2, 0],
                vec![0, 1, 2, 0, 1, 0],
                vec![0, 0, 0, 4, 2, 2],
                vec![1, 0, 3, 2, 1, 0],
            ],
            buffer_size: 6,
            sequences: vec![vec![0, 0], vec![2, 0, 0], vec![0, 4, 2, 1]],
            expected_valid: true,
            expected_solvable: true,
            expected_number_of_sequence_paths: Some(3),
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Force autohack, all datamine",
            data: vec![
                vec![0, 0, 1, 4, 1],
                vec![1, 3, 4, 0, 3],
                vec![0, 3, 1, 4, 4],
                vec![0, 3, 3, 0, 1],
                vec![1, 1, 0, 1, 1],
            ],
            buffer_size: 4,
            sequences: vec![vec![1, 3], vec![3, 1], vec![1, 0, 1]],
            expected_valid: true,
            expected_solvable: true,
            expected_selected_indices: Some(vec![0, 2]),
            force_autohack: true,
            ..Default::default()
        },
        MatrixTestCase {
            test_id: "Force autohack, custom daemon priorities",
            data: vec![
                vec![3, 3, 4, 1, 1, 0],
                vec![0, 4, 1, 0, 4, 0],
                vec![4, 1, 3, 1, 2, 1],
                vec![2, 4, 0, 0, 3, 1],
                vec![3, 2, 2, 2, 1, 3],
                vec![2, 2, 4, 3, 3, 2],
            ],
            buffer_size: 6,
            sequences: vec![
                vec![1, 0, 0],
                vec![2, 1, 1, 1],
                vec![1, 2, 3],
                vec![1, 2, 2],
                vec![1, 3],
            ],
            expected_valid: true,
            expected_solvable: true,
            expected_selected_indices: Some(vec![1, 3]),
            force_autohack: true,
            daemon_priorities: vec![Daemon::FriendlyTurrets, Daemon::TurretShutdown],
            daemons: Some(vec![
                Some(Daemon::Icepick),
                Some(Daemon::FriendlyTurrets),
                Some(Daemon::MassVulnerability),
                Some(Daemon::TurretShutdown),
                Some(Daemon::CameraShutdown),
            ]),
            ..Default::default()
        },
    ];

    for case in &cases {
        case.verify();
    }
}

#[test]
fn test_current_ui_solver_assertion() {
    let matrix = vec![
        vec![3, 4, 1, 0, 1],
        vec![0, 1, 1, 3, 1],
        vec![1, 3, 1, 0, 0],
        vec![1, 3, 0, 3, 1],
        vec![1, 1, 3, 0, 3],
    ];
    let breach = BreachProtocolData {
        data: matrix.clone(),
        matrix_size: 5,
        buffer_size: 4,
        sequences: vec![vec![1, 3], vec![1, 3]],
        daemons: vec![Some(Daemon::BasicDatamine), Some(Daemon::AdvancedDatamine)],
        daemon_names: vec!["基础数据挖掘".into(), "高级数据挖掘".into()],
    };

    let solution = calculate_sequence_path_data(&breach, &[0, 1]);
    assert!(solution.solution_valid);
    assert_eq!(solution.shortest_solution, Some(vec![1, 3]));

    let path = solution
        .shortest_solution_path
        .expect("shortest_solution_path must exist");
    assert_eq!(path.len(), 2);
    assert_eq!(path[0].1, 0);
    assert_eq!(path[0].0, path[1].0);
    let values: Vec<u8> = path.iter().map(|&(x, y)| matrix[y][x]).collect();
    assert_eq!(values, vec![1, 3]);
}

#[test]
fn test_force_autohack_2x_datamine_reward_maximization() {
    let data = vec![
        vec![0, 0, 1, 4, 1],
        vec![1, 3, 4, 0, 3],
        vec![0, 3, 1, 4, 4],
        vec![0, 3, 3, 0, 1],
        vec![1, 1, 0, 1, 1],
    ];
    let breach = BreachProtocolData {
        data,
        matrix_size: 5,
        buffer_size: 4,
        sequences: vec![vec![1, 3], vec![3, 1], vec![1, 0, 1]],
        daemons: vec![
            Some(Daemon::BasicDatamine),
            Some(Daemon::AdvancedDatamine),
            Some(Daemon::ExpertDatamine),
        ],
        daemon_names: vec![String::new(); 3],
    };

    // None of the 2.x datamines are prioritized: uses reward maximization order (1,2), (0,2), ...
    let config = Config::default();
    let (path_data, selected) = force_calculate_sequence_path_data(&config, &breach);
    assert!(path_data.solution_valid);
    assert_eq!(selected, vec![0, 2]);

    // When BasicDatamine IS prioritized, falls back to dropping common non-prioritized daemons top-to-bottom.
    let mut prioritized_cfg = Config::default();
    prioritized_cfg.daemon_priorities = vec![Daemon::BasicDatamine];

    let breach_explicit = BreachProtocolData {
        data: vec![
            vec![1, 2, 0, 0],
            vec![0, 4, 5, 0],
            vec![0, 0, 0, 0],
            vec![3, 0, 0, 0],
        ],
        matrix_size: 4,
        buffer_size: 3,
        // 0: [1, 3] solvable via (0,0)->(0,3)
        // 1: [2, 4] and 2: [4, 5] merge into [2, 4, 5] solvable via (1,0)->(1,1)->(2,1)
        sequences: vec![vec![1, 3], vec![2, 4], vec![4, 5]],
        daemons: vec![
            Some(Daemon::BasicDatamine),
            Some(Daemon::AdvancedDatamine),
            Some(Daemon::ExpertDatamine),
        ],
        daemon_names: vec![String::new(); 3],
    };

    // With no priorities: all 3 need length 5 > buffer 3. Reward maximization picks (1, 2).
    let (res_unprioritized, sel_unprioritized) =
        force_calculate_sequence_path_data(&Config::default(), &breach_explicit);
    assert!(res_unprioritized.solution_valid);
    assert_eq!(sel_unprioritized, vec![1, 2]);

    // With BasicDatamine prioritized: skips index 0, drops index 1 (AdvancedDatamine), tries [0, 2]
    // (unsolvable in buffer 3), then drops index 2 (ExpertDatamine), leaving [0].
    let (res_prioritized, sel_prioritized) =
        force_calculate_sequence_path_data(&prioritized_cfg, &breach_explicit);
    assert!(res_prioritized.solution_valid);
    assert_eq!(sel_prioritized, vec![0]);
}

#[test]
fn test_build_autohack_key_sequence_and_skips() {
    let kb = AutohackKeyBindings {
        activation: "enter".into(),
        up: "w".into(),
        down: "s".into(),
        left: "a".into(),
        right: "d".into(),
    };

    assert!(build_autohack_key_sequence(&[], &kb).is_empty());

    // Normal alternating movement without visited intermediates:
    // (0,0) -> (2,0) [d, d, enter] -> (2,2) [s, s, enter] -> (1,2) [a, enter] -> (1,0) [w, w, enter]
    let simple_path = vec![(2, 0), (2, 2), (1, 2), (1, 0)];
    assert_eq!(
        build_autohack_key_sequence(&simple_path, &kb),
        vec![
            "d", "d", "enter", "s", "s", "enter", "a", "enter", "w", "w", "enter"
        ]
    );

    // Skipping already-visited intermediate cells along row (positive & negative) and column (positive & negative):
    // 1. Horizontal positive skip over (2, 0):
    // (2,0) -> (2,2) -> (0,2) -> (0,0) -> (3,0)
    let horiz_pos_skip = vec![(2, 0), (2, 2), (0, 2), (0, 0), (3, 0)];
    assert_eq!(
        build_autohack_key_sequence(&horiz_pos_skip, &kb),
        vec![
            "d", "d", "enter", // (2, 0)
            "s", "s", "enter", // (2, 2)
            "a", "a", "enter", // (0, 2)
            "w", "w", "enter", // (0, 0)
            "d", "d", "enter", // (3, 0) skips (2, 0)
        ]
    );

    // 2. Vertical negative skip over (1, 2):
    // (1,0) -> (1,2) -> (2,2) -> (2,3) -> (1,3) -> (1,1)
    let vert_neg_skip = vec![(1, 0), (1, 2), (2, 2), (2, 3), (1, 3), (1, 1)];
    assert_eq!(
        build_autohack_key_sequence(&vert_neg_skip, &kb),
        vec![
            "d", "enter", // (1, 0)
            "s", "s", "enter", // (1, 2)
            "d", "enter", // (2, 2)
            "s", "enter", // (2, 3)
            "a", "enter", // (1, 3)
            "w", "enter", // (1, 1) skips (1, 2)
        ]
    );

    // 3. Vertical positive skip over (2, 1):
    // (2,0) -> (2,1) -> (0,1) -> (0,0) -> (2,0) cannot revisit, so:
    // (0,0)? Start at (0,0) -> (2,0) -> (2,1) -> (1,1) -> (1,0)? Wait: to revisit col 2 at row 0 and move down to (2,3):
    // (2,1) -> (2,1)? No, start (0,0) -> (2,0)? No, activate (2,1) first:
    // (1,0) -> (1,1) -> (2,1) -> (2,0) -> (0,0) -> (0,2)? No, col 2 row 0 -> col 2 row 3:
    // (2,0) -> (2,1)? No, (2,1) has to be visited BEFORE (2,0) -> (2,3):
    // (1,0) -> (1,1) -> (2,1) -> (2,0) -> (3,0)? No, after (2,0) we are in_row=false! That's col 2!
    // Wait: (1,0)[row0] -> (1,1)[col1] -> (2,1)[row1] -> (2,0)[col2] -> (0,0)[row0] -> ... can't do col 2 from (2,0) without moving in row 0 first.
    // Easy: (1,0)[r0] -> (1,1)[c1] -> (2,1)[r1] -> (2,2)[c2] -> (0,2)[r2] -> (0,0)[c0] -> (2,0)[r0] -> (2,3)[c2]!
    let vert_pos_skip = vec![
        (1, 0),
        (1, 1),
        (2, 1),
        (2, 2),
        (0, 2),
        (0, 0),
        (2, 0),
        (2, 3),
    ];
    assert_eq!(
        build_autohack_key_sequence(&vert_pos_skip, &kb),
        vec![
            "d", "enter", // (1, 0)
            "s", "enter", // (1, 1)
            "d", "enter", // (2, 1)
            "s", "enter", // (2, 2)
            "a", "a", "enter", // (0, 2)
            "w", "w", "enter", // (0, 0)
            "d", "enter", // (2, 0) skips (1, 0)
            "s", "enter", // (2, 3) skips both (2, 1) and (2, 2)
        ]
    );

    // 4. Horizontal negative skip over (1, 0):
    // (1,0) -> (1,2) -> (3,2) -> (3,0) -> (0,0):
    // From (3,0) to (0,0), (1,0) was already activated so only (2,0) and (0,0) require `left`.
    let horiz_neg_skip = vec![(1, 0), (1, 2), (3, 2), (3, 0), (0, 0)];
    assert_eq!(
        build_autohack_key_sequence(&horiz_neg_skip, &kb),
        vec![
            "d", "enter", // (1, 0)
            "s", "s", "enter", // (1, 2)
            "d", "d", "enter", // (3, 2)
            "w", "w", "enter", // (3, 0)
            "a", "a", "enter", // (0, 0) skips (1, 0)
        ]
    );
}
