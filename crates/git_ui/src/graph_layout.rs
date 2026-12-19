use collections::HashMap;
use git::{Oid, repository::InitialGraphCommitData};
use gpui::{Bounds, Hsla, PathBuilder, Pixels, Window, point, px};
use smallvec::{SmallVec, smallvec};
use std::{ops::Range, rc::Rc, sync::Arc};
use theme::AccentColors;

pub(crate) const COMPACT_LANE_WIDTH: Pixels = px(12.0);
pub(crate) const COMPACT_LEFT_PADDING: Pixels = px(8.0);
pub(crate) const COMPACT_CIRCLE_RADIUS: Pixels = px(3.5);
pub(crate) const COMPACT_LINE_WIDTH: Pixels = px(1.5);
pub(crate) const COMPACT_ROW_HEIGHT: Pixels = px(22.0);
pub(crate) const MAX_COMPACT_LANES: usize = 5;

pub(crate) fn compact_graph_width(num_lanes: usize) -> Pixels {
    let lanes = num_lanes.clamp(1, MAX_COMPACT_LANES);
    COMPACT_LEFT_PADDING + COMPACT_LANE_WIDTH * lanes as f32
}

pub(crate) fn accent_colors_count(accents: &AccentColors) -> usize {
    accents.0.len()
}

#[derive(Copy, Clone, Debug)]
pub(crate) struct BranchColor(pub(crate) u8);

#[derive(Debug)]
pub(crate) enum LaneState {
    Empty,
    Active {
        child: Oid,
        parent: Oid,
        color: Option<BranchColor>,
        starting_row: usize,
        starting_col: usize,
        destination_column: Option<usize>,
        segments: SmallVec<[CommitLineSegment; 1]>,
    },
}

impl LaneState {
    pub(crate) fn to_commit_lines(
        &mut self,
        ending_row: usize,
        lane_column: usize,
        parent_column: usize,
        parent_color: BranchColor,
    ) -> Option<CommitLine> {
        let state = std::mem::replace(self, LaneState::Empty);

        match state {
            LaneState::Active {
                #[cfg_attr(not(test), allow(unused_variables))]
                parent,
                #[cfg_attr(not(test), allow(unused_variables))]
                child,
                color,
                starting_row,
                starting_col,
                destination_column,
                mut segments,
            } => {
                let final_destination = destination_column.unwrap_or(parent_column);
                let final_color = color.unwrap_or(parent_color);

                Some(CommitLine {
                    #[cfg(test)]
                    child,
                    #[cfg(test)]
                    parent,
                    child_column: starting_col,
                    full_interval: starting_row..ending_row,
                    color_idx: final_color.0 as usize,
                    segments: {
                        match segments.last_mut() {
                            Some(CommitLineSegment::Straight { to_row })
                                if *to_row == usize::MAX =>
                            {
                                if final_destination != lane_column {
                                    *to_row = ending_row - 1;

                                    let curved_line = CommitLineSegment::Curve {
                                        to_column: final_destination,
                                        on_row: ending_row,
                                        curve_kind: CurveKind::Checkout,
                                    };

                                    if *to_row == starting_row {
                                        let last_index = segments.len() - 1;
                                        segments[last_index] = curved_line;
                                    } else {
                                        segments.push(curved_line);
                                    }
                                } else {
                                    *to_row = ending_row;
                                }
                            }
                            Some(CommitLineSegment::Curve {
                                on_row,
                                to_column,
                                curve_kind,
                            }) if *on_row == usize::MAX => {
                                if *to_column == usize::MAX {
                                    *to_column = final_destination;
                                }
                                if matches!(curve_kind, CurveKind::Merge) {
                                    *on_row = starting_row + 1;
                                    if *on_row < ending_row {
                                        if *to_column != final_destination {
                                            segments.push(CommitLineSegment::Straight {
                                                to_row: ending_row - 1,
                                            });
                                            segments.push(CommitLineSegment::Curve {
                                                to_column: final_destination,
                                                on_row: ending_row,
                                                curve_kind: CurveKind::Checkout,
                                            });
                                        } else {
                                            segments.push(CommitLineSegment::Straight {
                                                to_row: ending_row,
                                            });
                                        }
                                    } else if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    }
                                } else {
                                    *on_row = ending_row;
                                    if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row,
                                        });
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    }
                                }
                            }
                            Some(CommitLineSegment::Curve {
                                on_row, to_column, ..
                            }) => {
                                if *on_row < ending_row {
                                    if *to_column != final_destination {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row - 1,
                                        });
                                        segments.push(CommitLineSegment::Curve {
                                            to_column: final_destination,
                                            on_row: ending_row,
                                            curve_kind: CurveKind::Checkout,
                                        });
                                    } else {
                                        segments.push(CommitLineSegment::Straight {
                                            to_row: ending_row,
                                        });
                                    }
                                } else if *to_column != final_destination {
                                    segments.push(CommitLineSegment::Curve {
                                        to_column: final_destination,
                                        on_row: ending_row,
                                        curve_kind: CurveKind::Checkout,
                                    });
                                }
                            }
                            _ => {}
                        }

                        segments
                    },
                })
            }
            LaneState::Empty => None,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        match self {
            LaneState::Empty => true,
            LaneState::Active { .. } => false,
        }
    }
}

pub(crate) struct CommitEntry {
    pub(crate) data: Arc<InitialGraphCommitData>,
    pub(crate) lane: usize,
    pub(crate) color_idx: usize,
}

pub(crate) type ActiveLaneIdx = usize;

pub(crate) enum AllCommitCount {
    NotLoaded,
    Loading(usize),
    FullyLoaded(usize),
}

#[derive(Debug)]
pub(crate) enum CurveKind {
    Merge,
    Checkout,
}

#[derive(Debug)]
pub(crate) enum CommitLineSegment {
    Straight {
        to_row: usize,
    },
    Curve {
        to_column: usize,
        on_row: usize,
        curve_kind: CurveKind,
    },
}

#[derive(Debug)]
pub(crate) struct CommitLine {
    #[cfg(test)]
    pub(crate) child: Oid,
    #[cfg(test)]
    pub(crate) parent: Oid,
    pub(crate) child_column: usize,
    pub(crate) full_interval: Range<usize>,
    pub(crate) color_idx: usize,
    pub(crate) segments: SmallVec<[CommitLineSegment; 1]>,
}

impl CommitLine {
    pub(crate) fn get_first_visible_segment_idx(
        &self,
        first_visible_row: usize,
    ) -> Option<(usize, usize)> {
        if first_visible_row > self.full_interval.end {
            return None;
        } else if first_visible_row <= self.full_interval.start {
            return Some((0, self.child_column));
        }

        let mut current_column = self.child_column;

        for (idx, segment) in self.segments.iter().enumerate() {
            match segment {
                CommitLineSegment::Straight { to_row } => {
                    if *to_row >= first_visible_row {
                        return Some((idx, current_column));
                    }
                }
                CommitLineSegment::Curve {
                    to_column, on_row, ..
                } => {
                    if *on_row >= first_visible_row {
                        return Some((idx, current_column));
                    }
                    current_column = *to_column;
                }
            }
        }

        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct CommitLineKey {
    pub(crate) child: Oid,
    pub(crate) parent: Oid,
}

pub(crate) struct GraphData {
    pub(crate) lane_states: SmallVec<[LaneState; 8]>,
    pub(crate) lane_colors: HashMap<ActiveLaneIdx, BranchColor>,
    pub(crate) parent_to_lanes: HashMap<Oid, SmallVec<[usize; 1]>>,
    pub(crate) next_color: BranchColor,
    pub(crate) accent_colors_count: usize,
    pub(crate) commits: Vec<Rc<CommitEntry>>,
    pub(crate) max_commit_count: AllCommitCount,
    pub(crate) max_lanes: usize,
    pub(crate) lines: Vec<Rc<CommitLine>>,
    pub(crate) active_commit_lines: HashMap<CommitLineKey, usize>,
    pub(crate) active_commit_lines_by_parent: HashMap<Oid, SmallVec<[usize; 1]>>,
}

impl GraphData {
    pub(crate) fn new(accent_colors_count: usize) -> Self {
        GraphData {
            lane_states: SmallVec::default(),
            lane_colors: HashMap::default(),
            parent_to_lanes: HashMap::default(),
            next_color: BranchColor(0),
            accent_colors_count: accent_colors_count.max(1),
            commits: Vec::default(),
            max_commit_count: AllCommitCount::NotLoaded,
            max_lanes: 0,
            lines: Vec::default(),
            active_commit_lines: HashMap::default(),
            active_commit_lines_by_parent: HashMap::default(),
        }
    }

    pub(crate) fn clear(&mut self) {
        self.lane_states.clear();
        self.lane_colors.clear();
        self.parent_to_lanes.clear();
        self.commits.clear();
        self.lines.clear();
        self.active_commit_lines.clear();
        self.active_commit_lines_by_parent.clear();
        self.next_color = BranchColor(0);
        self.max_commit_count = AllCommitCount::NotLoaded;
        self.max_lanes = 0;
    }

    pub(crate) fn visible_max_lanes(&self, range: Range<usize>) -> usize {
        if range.is_empty() || self.commits.is_empty() {
            return 1;
        }
        let start = range.start.min(self.commits.len());
        let end = range.end.min(self.commits.len());
        let mut max_lane = 0usize;

        for commit in &self.commits[start..end] {
            max_lane = max_lane.max(commit.lane);
        }

        for line in &self.lines {
            if line.full_interval.end < start || line.full_interval.start >= end {
                continue;
            }
            let mut prev_row = line.full_interval.start;
            let mut prev_col = line.child_column;
            for segment in &line.segments {
                match segment {
                    CommitLineSegment::Straight { to_row } => {
                        if *to_row >= start && prev_row < end {
                            max_lane = max_lane.max(prev_col);
                        }
                        prev_row = *to_row;
                    }
                    CommitLineSegment::Curve {
                        to_column,
                        on_row,
                        ..
                    } => {
                        if *on_row >= start && prev_row < end {
                            max_lane = max_lane.max(prev_col).max(*to_column);
                        }
                        prev_row = *on_row;
                        prev_col = *to_column;
                    }
                }
            }
        }

        (max_lane + 1).clamp(1, MAX_COMPACT_LANES)
    }

    pub(crate) fn first_empty_lane_idx(&mut self) -> ActiveLaneIdx {
        self.lane_states
            .iter()
            .position(LaneState::is_empty)
            .unwrap_or_else(|| {
                self.lane_states.push(LaneState::Empty);
                self.lane_states.len() - 1
            })
    }

    pub(crate) fn get_lane_color(&mut self, lane_idx: ActiveLaneIdx) -> BranchColor {
        let accent_colors_count = self.accent_colors_count;
        *self.lane_colors.entry(lane_idx).or_insert_with(|| {
            let color_idx = self.next_color;
            self.next_color = BranchColor((self.next_color.0 + 1) % accent_colors_count as u8);
            color_idx
        })
    }

    pub(crate) fn add_commits(&mut self, commits: &[Arc<InitialGraphCommitData>]) {
        self.commits.reserve(commits.len());
        self.lines.reserve(commits.len() / 2);

        for commit in commits.iter() {
            let commit_row = self.commits.len();

            let commit_lane = self
                .parent_to_lanes
                .get(&commit.sha)
                .and_then(|lanes| lanes.iter().min().copied());

            let commit_lane = commit_lane.unwrap_or_else(|| self.first_empty_lane_idx());

            let commit_color = self.get_lane_color(commit_lane);

            if let Some(lanes) = self.parent_to_lanes.remove(&commit.sha) {
                for lane_column in lanes {
                    let state = &mut self.lane_states[lane_column];

                    if let LaneState::Active {
                        starting_row,
                        segments,
                        ..
                    } = state
                    {
                        if let Some(CommitLineSegment::Curve {
                            to_column,
                            curve_kind: CurveKind::Merge,
                            ..
                        }) = segments.first_mut()
                        {
                            let curve_row = *starting_row + 1;
                            let would_overlap =
                                if lane_column != commit_lane && curve_row < commit_row {
                                    self.commits[curve_row..commit_row]
                                        .iter()
                                        .any(|c| c.lane == commit_lane)
                                } else {
                                    false
                                };

                            if would_overlap {
                                *to_column = lane_column;
                            }
                        }
                    }

                    if let Some(commit_line) =
                        state.to_commit_lines(commit_row, lane_column, commit_lane, commit_color)
                    {
                        self.lines.push(Rc::new(commit_line));
                    }
                }
            }

            commit
                .parents
                .iter()
                .enumerate()
                .for_each(|(parent_idx, parent)| {
                    if parent_idx == 0 {
                        self.lane_states[commit_lane] = LaneState::Active {
                            parent: *parent,
                            child: commit.sha,
                            color: Some(commit_color),
                            starting_col: commit_lane,
                            starting_row: commit_row,
                            destination_column: None,
                            segments: smallvec![CommitLineSegment::Straight { to_row: usize::MAX }],
                        };

                        self.parent_to_lanes
                            .entry(*parent)
                            .or_default()
                            .push(commit_lane);
                    } else {
                        let new_lane = self.first_empty_lane_idx();

                        self.lane_states[new_lane] = LaneState::Active {
                            parent: *parent,
                            child: commit.sha,
                            color: None,
                            starting_col: commit_lane,
                            starting_row: commit_row,
                            destination_column: None,
                            segments: smallvec![CommitLineSegment::Curve {
                                to_column: usize::MAX,
                                on_row: usize::MAX,
                                curve_kind: CurveKind::Merge,
                            },],
                        };

                        self.parent_to_lanes
                            .entry(*parent)
                            .or_default()
                            .push(new_lane);
                    }
                });

            self.max_lanes = self.max_lanes.max(self.lane_states.len());

            self.commits.push(Rc::new(CommitEntry {
                data: commit.clone(),
                lane: commit_lane,
                color_idx: commit_color.0 as usize,
            }));
        }

        self.max_commit_count = AllCommitCount::Loading(self.commits.len());
    }
}

pub(crate) fn lane_center_x(
    bounds: Bounds<Pixels>,
    lane: f32,
    left_padding: Pixels,
    lane_width: Pixels,
) -> Pixels {
    bounds.origin.x + left_padding + lane * lane_width + lane_width / 2.0
}

pub(crate) fn to_row_center(
    to_row: usize,
    row_height: Pixels,
    scroll_offset: Pixels,
    bounds: Bounds<Pixels>,
) -> Pixels {
    bounds.origin.y + to_row as f32 * row_height + row_height / 2.0 - scroll_offset
}

pub(crate) fn fill_circle(
    center_x: Pixels,
    center_y: Pixels,
    radius: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::fill();

    builder.move_to(point(center_x + radius, center_y));

    builder.arc_to(
        point(radius, radius),
        px(0.),
        false,
        true,
        point(center_x - radius, center_y),
    );
    builder.arc_to(
        point(radius, radius),
        px(0.),
        false,
        true,
        point(center_x + radius, center_y),
    );
    builder.close();

    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Paints a horizontal dashed line between two x positions at a given y, used
/// to connect a branch/tag ref label in the gutter to its commit node.
pub(crate) fn paint_dashed_connector(
    from_x: Pixels,
    to_x: Pixels,
    y: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    const DASH: f32 = 4.0;
    const GAP: f32 = 3.0;
    const THICKNESS: f32 = 1.0;

    let (start, end) = if from_x <= to_x {
        (from_x, to_x)
    } else {
        (to_x, from_x)
    };

    let mut x = start;
    while x < end {
        let segment_end = (x + px(DASH)).min(end);
        let dash_bounds = Bounds::new(
            point(x, y - px(THICKNESS / 2.0)),
            gpui::Size {
                width: segment_end - x,
                height: px(THICKNESS),
            },
        );
        window.paint_quad(gpui::fill(dash_bounds, color));
        x = segment_end + px(GAP);
    }
}

/// Draws a commit node: a background-colored "halo" ring that masks any
/// connector lines passing through the lane, an outer ring in the branch
/// color, and a lighter center so the node reads as a clear, distinct point.
pub(crate) fn draw_commit_circle(
    center_x: Pixels,
    center_y: Pixels,
    radius: Pixels,
    stroke_width: Pixels,
    halo_width: Pixels,
    color: Hsla,
    background: Hsla,
    window: &mut Window,
) {
    fill_circle(center_x, center_y, radius + halo_width, background, window);
    fill_circle(center_x, center_y, radius, color, window);
    fill_circle(
        center_x,
        center_y,
        (radius - stroke_width).max(px(0.)),
        background,
        window,
    );
}

fn paint_compact_vertical_segment(
    x: Pixels,
    y0: Pixels,
    y1: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    if y1 <= y0 {
        return;
    }
    let bounds = Bounds::new(
        point(x - COMPACT_LINE_WIDTH / 2.0, y0),
        gpui::Size {
            width: COMPACT_LINE_WIDTH,
            height: y1 - y0,
        },
    );
    window.paint_quad(gpui::fill(bounds, color));
}

fn paint_compact_curve_segment(
    from_x: Pixels,
    from_y: Pixels,
    to_x: Pixels,
    to_y: Pixels,
    color: Hsla,
    window: &mut Window,
) {
    if (from_x - to_x).abs() < px(0.5) {
        paint_compact_vertical_segment(from_x, from_y, to_y, color, window);
        return;
    }
    let mut builder = PathBuilder::stroke(COMPACT_LINE_WIDTH);
    builder.move_to(point(from_x, from_y));
    let mid_y = (from_y + to_y) / 2.0;
    builder.cubic_bezier_to(
        point(to_x, to_y),
        point(from_x, mid_y),
        point(to_x, mid_y),
    );
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(crate) fn paint_compact_graph_row(
    row_index: usize,
    graph_data: &GraphData,
    is_head: bool,
    is_unpushed: bool,
    accents: &AccentColors,
    head_highlight_color: Hsla,
    ahead_highlight_color: Hsla,
    row_bg: Hsla,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let clamp_col = |col: usize| col.min(MAX_COMPACT_LANES - 1);
    let col_x = |col: usize| {
        lane_center_x(
            bounds,
            clamp_col(col) as f32,
            COMPACT_LEFT_PADDING,
            COMPACT_LANE_WIDTH,
        )
    };

    let top_y = bounds.origin.y - px(1.0);
    let bottom_y = bounds.origin.y + bounds.size.height + px(1.0);
    let center_y = bounds.origin.y + bounds.size.height / 2.0;

    for line in &graph_data.lines {
        if row_index < line.full_interval.start || row_index > line.full_interval.end {
            continue;
        }
        let line_color = accents.color_for_index(line.color_idx as u32);
        let mut prev_row = line.full_interval.start;
        let mut prev_col = line.child_column;

        for segment in &line.segments {
            match segment {
                CommitLineSegment::Straight { to_row } => {
                    if row_index >= prev_row && row_index <= *to_row {
                        let x = col_x(prev_col);
                        let y0 = if row_index == line.full_interval.start {
                            center_y
                        } else {
                            top_y
                        };
                        let y1 = if row_index == line.full_interval.end {
                            center_y
                        } else {
                            bottom_y
                        };
                        paint_compact_vertical_segment(x, y0, y1, line_color, window);
                    }
                    prev_row = *to_row;
                }
                CommitLineSegment::Curve {
                    to_column,
                    on_row,
                    curve_kind,
                } => {
                    match curve_kind {
                        CurveKind::Merge => {
                            if row_index == prev_row {
                                paint_compact_curve_segment(
                                    col_x(prev_col),
                                    center_y,
                                    col_x(*to_column),
                                    bottom_y,
                                    line_color,
                                    window,
                                );
                            } else if row_index > prev_row && row_index <= *on_row {
                                let y1 = if row_index == line.full_interval.end {
                                    center_y
                                } else {
                                    bottom_y
                                };
                                paint_compact_vertical_segment(
                                    col_x(*to_column),
                                    top_y,
                                    y1,
                                    line_color,
                                    window,
                                );
                            }
                        }
                        CurveKind::Checkout => {
                            if row_index == *on_row {
                                paint_compact_curve_segment(
                                    col_x(prev_col),
                                    top_y,
                                    col_x(*to_column),
                                    center_y,
                                    line_color,
                                    window,
                                );
                            } else if row_index > prev_row && row_index < *on_row {
                                let y0 = if row_index == line.full_interval.start {
                                    center_y
                                } else {
                                    top_y
                                };
                                paint_compact_vertical_segment(
                                    col_x(prev_col),
                                    y0,
                                    bottom_y,
                                    line_color,
                                    window,
                                );
                            }
                        }
                    }
                    prev_col = *to_column;
                    prev_row = *on_row;
                }
            }
        }
    }

    if let Some(commit_entry) = graph_data.commits.get(row_index) {
        let commit_x = col_x(commit_entry.lane);
        let node_color = accents.color_for_index(commit_entry.color_idx as u32);
        let is_merge = commit_entry.data.parents.len() > 1;

        if is_head {
            fill_circle(
                commit_x,
                center_y,
                COMPACT_CIRCLE_RADIUS + px(1.5),
                head_highlight_color,
                window,
            );
            fill_circle(commit_x, center_y, COMPACT_CIRCLE_RADIUS, row_bg, window);
            fill_circle(
                commit_x,
                center_y,
                (COMPACT_CIRCLE_RADIUS - px(1.0)).max(px(1.5)),
                head_highlight_color,
                window,
            );
        } else if is_merge {
            draw_commit_circle(
                commit_x,
                center_y,
                COMPACT_CIRCLE_RADIUS,
                px(1.75),
                px(1.5),
                node_color,
                row_bg,
                window,
            );
        } else if is_unpushed {
            fill_circle(
                commit_x,
                center_y,
                COMPACT_CIRCLE_RADIUS + px(0.5),
                ahead_highlight_color,
                window,
            );
            fill_circle(
                commit_x,
                center_y,
                (COMPACT_CIRCLE_RADIUS - px(1.0)).max(px(1.5)),
                row_bg,
                window,
            );
            fill_circle(
                commit_x,
                center_y,
                (COMPACT_CIRCLE_RADIUS - px(1.75)).max(px(1.0)),
                node_color,
                window,
            );
        } else {
            fill_circle(commit_x, center_y, COMPACT_CIRCLE_RADIUS, node_color, window);
        }
    }
}

/// Paints vertical continuation lines for a non-commit child row (e.g. an expanded
/// changed-file row) inserted immediately after commit `after_commit_row_index`.
pub fn paint_compact_graph_continuation_row(
    after_commit_row_index: usize,
    graph_data: &GraphData,
    accents: &AccentColors,
    bounds: Bounds<Pixels>,
    window: &mut Window,
) {
    let clamp_col = |col: usize| col.min(MAX_COMPACT_LANES - 1);
    let col_x = |col: usize| {
        lane_center_x(
            bounds,
            clamp_col(col) as f32,
            COMPACT_LEFT_PADDING,
            COMPACT_LANE_WIDTH,
        )
    };

    let top_y = bounds.origin.y - px(1.0);
    let bottom_y = bounds.origin.y + bounds.size.height + px(1.0);

    for line in &graph_data.lines {
        if after_commit_row_index < line.full_interval.start
            || after_commit_row_index >= line.full_interval.end
        {
            continue;
        }
        let line_color = accents.color_for_index(line.color_idx as u32);
        let mut prev_row = line.full_interval.start;
        let mut prev_col = line.child_column;

        for segment in &line.segments {
            match segment {
                CommitLineSegment::Straight { to_row } => {
                    if after_commit_row_index >= prev_row && after_commit_row_index < *to_row {
                        paint_compact_vertical_segment(
                            col_x(prev_col),
                            top_y,
                            bottom_y,
                            line_color,
                            window,
                        );
                    }
                    prev_row = *to_row;
                }
                CommitLineSegment::Curve {
                    to_column,
                    on_row,
                    curve_kind,
                } => {
                    if after_commit_row_index >= prev_row && after_commit_row_index < *on_row {
                        let col = match curve_kind {
                            CurveKind::Merge => *to_column,
                            CurveKind::Checkout => prev_col,
                        };
                        paint_compact_vertical_segment(
                            col_x(col),
                            top_y,
                            bottom_y,
                            line_color,
                            window,
                        );
                    }
                    prev_col = *to_column;
                    prev_row = *on_row;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dummy_commit(lane: usize) -> Rc<CommitEntry> {
        Rc::new(CommitEntry {
            data: Arc::new(InitialGraphCommitData {
                sha: Oid::from_bytes(&[lane as u8; 20]).unwrap(),
                parents: SmallVec::new(),
                ref_names: Vec::new(),
            }),
            lane,
            color_idx: 0,
        })
    }

    #[test]
    fn test_compact_row_height_matches_vscode_22px() {
        assert_eq!(COMPACT_ROW_HEIGHT, px(22.0));
        assert!(compact_graph_width(1) <= px(20.0));
    }

    #[test]
    fn test_visible_max_lanes_adapts_to_window() {
        let mut graph = GraphData::new(4);
        graph.max_lanes = 5;
        for _ in 0..10 {
            graph.commits.push(dummy_commit(0));
        }
        for _ in 10..15 {
            graph.commits.push(dummy_commit(4));
        }
        assert_eq!(graph.visible_max_lanes(0..10), 1);
        assert_eq!(graph.visible_max_lanes(8..12), 5);
        assert!(compact_graph_width(graph.visible_max_lanes(0..10)) <= px(20.0));
    }
}
