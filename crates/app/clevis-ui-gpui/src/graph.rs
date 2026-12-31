use clevis_ui::{UiGraphEdge, UiGraphNode, UiTone};
use std::collections::{HashMap, VecDeque};

pub(crate) const NODE_WIDTH: f32 = 170.0;
pub(crate) const NODE_HEIGHT: f32 = 56.0;
const COLUMN_GAP: f32 = 30.0;
const LAYER_GAP: f32 = 38.0;
const PAD: f32 = 8.0;
const LABEL_WIDTH: f32 = 54.0;
const MAX_ROW_COLUMNS: usize = 3;
pub(crate) const VIEWPORT_WIDTH: f32 = 560.0;
pub(crate) const VIEWPORT_HEIGHT: f32 = 390.0;
pub(crate) const DEFAULT_PAN_X: f32 = 0.0;
pub(crate) const DEFAULT_PAN_Y: f32 = 8.0;
pub(crate) const FOCUS_ZOOM: f32 = 1.25;
pub(crate) const MIN_ZOOM: f32 = 0.4;
pub(crate) const MAX_ZOOM: f32 = 2.0;

#[derive(Clone, Debug)]
pub(crate) struct GraphNodePos {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct GraphSegment {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct GraphLabelPos {
    pub text: String,
    pub x: f32,
    pub y: f32,
    pub width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArrowDirection {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct GraphArrow {
    pub direction: ArrowDirection,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct GraphEdgeRoute {
    pub from: usize,
    pub to: usize,
    pub tone: UiTone,
    pub segments: Vec<GraphSegment>,
    pub label: Option<GraphLabelPos>,
    pub arrow: GraphArrow,
}

#[derive(Clone, Debug)]
pub(crate) struct GraphLayout {
    pub width: f32,
    pub height: f32,
    pub nodes: Vec<GraphNodePos>,
    pub edges: Vec<GraphEdgeRoute>,
}

struct Tarjan<'a> {
    adjacency: &'a [Vec<usize>],
    next_index: usize,
    indices: Vec<Option<usize>>,
    low: Vec<usize>,
    stack: Vec<usize>,
    on_stack: Vec<bool>,
    components: Vec<usize>,
    component_count: usize,
}

impl<'a> Tarjan<'a> {
    fn visit(&mut self, node: usize) {
        self.indices[node] = Some(self.next_index);
        self.low[node] = self.next_index;
        self.next_index += 1;
        self.stack.push(node);
        self.on_stack[node] = true;
        for &neighbor in &self.adjacency[node] {
            if self.indices[neighbor].is_none() {
                self.visit(neighbor);
                self.low[node] = self.low[node].min(self.low[neighbor]);
            } else if self.on_stack[neighbor] {
                self.low[node] = self.low[node].min(self.indices[neighbor].unwrap_or(0));
            }
        }
        if Some(self.low[node]) == self.indices[node] {
            loop {
                let Some(member) = self.stack.pop() else {
                    break;
                };
                self.on_stack[member] = false;
                self.components[member] = self.component_count;
                if member == node {
                    break;
                }
            }
            self.component_count += 1;
        }
    }
}

fn strongly_connected(node_count: usize, adjacency: &[Vec<usize>]) -> (Vec<usize>, usize) {
    let mut tarjan = Tarjan {
        adjacency,
        next_index: 0,
        indices: vec![None; node_count],
        low: vec![0; node_count],
        stack: Vec::new(),
        on_stack: vec![false; node_count],
        components: vec![0; node_count],
        component_count: 0,
    };
    for node in 0..node_count {
        if tarjan.indices[node].is_none() {
            tarjan.visit(node);
        }
    }
    (tarjan.components, tarjan.component_count)
}

fn vertical(x: f32, from_y: f32, to_y: f32) -> GraphSegment {
    GraphSegment {
        x: x - 0.75,
        y: from_y.min(to_y),
        w: 1.5,
        h: (to_y - from_y).abs(),
    }
}

fn horizontal(y: f32, from_x: f32, to_x: f32) -> GraphSegment {
    GraphSegment {
        x: from_x.min(to_x),
        y: y - 0.75,
        w: (to_x - from_x).abs(),
        h: 1.5,
    }
}

/// Deterministic top-down layered layout for directed dependency graphs.
/// Edges point from a depender (`from`) to the provider it needs (`to`);
/// strongly connected groups share a row and their edges loop underneath it.
pub(crate) fn layout_graph(nodes: &[UiGraphNode], edges: &[UiGraphEdge]) -> GraphLayout {
    let node_count = nodes.len();
    if node_count == 0 {
        return GraphLayout {
            width: 0.0,
            height: 0.0,
            nodes: Vec::new(),
            edges: Vec::new(),
        };
    }
    let index: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(position, node)| (node.id.as_str(), position))
        .collect();
    let mut adjacency = vec![Vec::new(); node_count];
    let mut valid_edges: Vec<(usize, usize, Option<String>, UiTone)> = Vec::new();
    for edge in edges {
        let (Some(&from), Some(&to)) = (index.get(edge.from.as_str()), index.get(edge.to.as_str()))
        else {
            continue;
        };
        if from == to {
            continue;
        }
        adjacency[from].push(to);
        valid_edges.push((from, to, edge.label.clone(), edge.tone));
    }
    for list in &mut adjacency {
        list.sort_unstable();
        list.dedup();
    }
    let (components, component_count) = strongly_connected(node_count, &adjacency);
    let mut component_adjacency = vec![Vec::new(); component_count];
    for &(from, to, _, _) in &valid_edges {
        let source = components[from];
        let target = components[to];
        if source != target {
            component_adjacency[source].push(target);
        }
    }
    for list in &mut component_adjacency {
        list.sort_unstable();
        list.dedup();
    }
    let mut indegree = vec![0usize; component_count];
    for list in &component_adjacency {
        for &next in list {
            indegree[next] += 1;
        }
    }
    let mut queue: VecDeque<usize> = (0..component_count)
        .filter(|&component| indegree[component] == 0)
        .collect();
    let mut component_layer = vec![0usize; component_count];
    while let Some(component) = queue.pop_front() {
        for &next in &component_adjacency[component] {
            if component_layer[next] < component_layer[component] + 1 {
                component_layer[next] = component_layer[component] + 1;
            }
            indegree[next] -= 1;
            if indegree[next] == 0 {
                queue.push_back(next);
            }
        }
    }
    let component_layers: Vec<usize> = (0..node_count)
        .map(|node| component_layer[components[node]])
        .collect();
    let component_layer_count = component_layers.iter().copied().max().unwrap_or(0) + 1;
    let mut component_nodes: Vec<Vec<usize>> = vec![Vec::new(); component_layer_count];
    for (node, &layer) in component_layers.iter().enumerate() {
        component_nodes[layer].push(node);
    }
    // Long layers wrap into sub-rows so wide graph data (for example a
    // v-kernel with virtual plugins) stays inside the fixed viewport.
    let mut layer_nodes: Vec<Vec<usize>> = Vec::new();
    for members in &component_nodes {
        for chunk in members.chunks(MAX_ROW_COLUMNS) {
            layer_nodes.push(chunk.to_vec());
        }
    }
    let layer_count = layer_nodes.len().max(1);
    let mut node_layers = vec![0usize; node_count];
    for (row, members) in layer_nodes.iter().enumerate() {
        for &node in members {
            node_layers[node] = row;
        }
    }
    let max_row_len = layer_nodes.iter().map(Vec::len).max().unwrap_or(1).max(1);
    let max_row_width =
        max_row_len as f32 * NODE_WIDTH + max_row_len.saturating_sub(1) as f32 * COLUMN_GAP;
    let mut positions = vec![GraphNodePos { x: 0.0, y: 0.0 }; node_count];
    for (layer, members) in layer_nodes.iter().enumerate() {
        let row_width =
            members.len() as f32 * NODE_WIDTH + members.len().saturating_sub(1) as f32 * COLUMN_GAP;
        let start_x = PAD + (max_row_width - row_width) / 2.0;
        let y = PAD + layer as f32 * (NODE_HEIGHT + LAYER_GAP);
        for (index, &node) in members.iter().enumerate() {
            positions[node] = GraphNodePos {
                x: start_x + index as f32 * (NODE_WIDTH + COLUMN_GAP),
                y,
            };
        }
    }
    let base_width = PAD * 2.0 + max_row_width;
    let base_height = PAD * 2.0
        + layer_count as f32 * NODE_HEIGHT
        + layer_count.saturating_sub(1) as f32 * LAYER_GAP;

    let mut cross_tracks: HashMap<(usize, usize), usize> = HashMap::new();
    let mut same_pair_counts: HashMap<(usize, usize), usize> = HashMap::new();
    for &(from, to, _, _) in &valid_edges {
        if node_layers[from] == node_layers[to]
            && (positions[from].x - positions[to].x).abs() <= NODE_WIDTH + COLUMN_GAP + 0.5
        {
            let pair = if positions[from].x <= positions[to].x {
                (from, to)
            } else {
                (to, from)
            };
            *same_pair_counts.entry(pair).or_insert(0) += 1;
        }
    }
    let mut same_pair_tracks: HashMap<(usize, usize), usize> = HashMap::new();
    let mut same_layer_tracks: HashMap<usize, usize> = HashMap::new();
    let mut routes = Vec::new();
    let mut max_x = base_width;
    let mut max_y = base_height;
    for (from, to, label, tone) in valid_edges {
        let from_layer = node_layers[from];
        let to_layer = node_layers[to];
        let from_pos = &positions[from];
        let to_pos = &positions[to];
        if to_layer > from_layer {
            let start = (from_pos.x + NODE_WIDTH / 2.0, from_pos.y + NODE_HEIGHT);
            let end = (to_pos.x + NODE_WIDTH / 2.0, to_pos.y);
            let track = cross_tracks.entry((from_layer, to_layer)).or_insert(0);
            let offset = match *track % 3 {
                0 => 0.0,
                1 => 10.0,
                _ => -10.0,
            };
            *track += 1;
            let mid_y = (start.1 + end.1) / 2.0 + offset;
            let mut segments = Vec::new();
            if (mid_y - start.1).abs() > 0.0 {
                segments.push(vertical(start.0, start.1, mid_y));
            }
            if (end.0 - start.0).abs() > 0.0 {
                segments.push(horizontal(mid_y, start.0, end.0));
            }
            if (end.1 - mid_y).abs() > 0.0 {
                segments.push(vertical(end.0, mid_y, end.1));
            }
            let straight = (end.0 - start.0).abs() < 0.5;
            let label_pos = label.map(|text| GraphLabelPos {
                text,
                x: if straight {
                    start.0 + 6.0
                } else {
                    (start.0 + end.0) / 2.0 - LABEL_WIDTH / 2.0
                },
                y: mid_y - 7.0,
                width: LABEL_WIDTH,
            });
            routes.push(GraphEdgeRoute {
                from,
                to,
                tone,
                segments,
                label: label_pos,
                arrow: GraphArrow {
                    direction: ArrowDirection::Down,
                    x: end.0,
                    y: end.1,
                },
            });
        } else if (from_pos.x - to_pos.x).abs() <= NODE_WIDTH + COLUMN_GAP + 0.5 {
            let pair = if from_pos.x <= to_pos.x {
                (from, to)
            } else {
                (to, from)
            };
            let total = same_pair_counts.get(&pair).copied().unwrap_or(1);
            let track_index = {
                let track = same_pair_tracks.entry(pair).or_insert(0);
                let index = *track;
                *track += 1;
                index
            };
            let offset = if total <= 1 {
                0.0
            } else if track_index % 2 == 0 {
                -10.0
            } else {
                10.0
            };
            let y = from_pos.y + NODE_HEIGHT / 2.0 + offset;
            let target_right = to_pos.x > from_pos.x;
            let start_x = if target_right {
                from_pos.x + NODE_WIDTH
            } else {
                from_pos.x
            };
            let end_x = if target_right {
                to_pos.x
            } else {
                to_pos.x + NODE_WIDTH
            };
            let segments = vec![horizontal(y, start_x, end_x)];
            let label_pos = label.map(|text| GraphLabelPos {
                text,
                x: (start_x + end_x) / 2.0 - LABEL_WIDTH / 2.0,
                y: y - 20.0,
                width: LABEL_WIDTH,
            });
            let arrow = if target_right {
                GraphArrow {
                    direction: ArrowDirection::Right,
                    x: end_x,
                    y,
                }
            } else {
                GraphArrow {
                    direction: ArrowDirection::Left,
                    x: end_x,
                    y,
                }
            };
            routes.push(GraphEdgeRoute {
                from,
                to,
                tone,
                segments,
                label: label_pos,
                arrow,
            });
        } else {
            let track = same_layer_tracks.entry(from_layer).or_insert(0);
            let current_track = *track;
            *track += 1;
            let start = (from_pos.x + NODE_WIDTH / 2.0, from_pos.y + NODE_HEIGHT);
            let end = (to_pos.x + NODE_WIDTH / 2.0, to_pos.y + NODE_HEIGHT);
            let row_bottom = from_pos.y + NODE_HEIGHT;
            let loop_y = row_bottom + 18.0 + current_track as f32 * 18.0;
            let segments = vec![
                vertical(start.0, start.1, loop_y),
                horizontal(loop_y, start.0, end.0),
                vertical(end.0, loop_y, end.1),
            ];
            let label_pos = label.map(|text| GraphLabelPos {
                text,
                x: (start.0 + end.0) / 2.0 - LABEL_WIDTH / 2.0,
                y: loop_y - 7.0,
                width: LABEL_WIDTH,
            });
            routes.push(GraphEdgeRoute {
                from,
                to,
                tone,
                segments,
                label: label_pos,
                arrow: GraphArrow {
                    direction: ArrowDirection::Up,
                    x: end.0,
                    y: end.1,
                },
            });
        }
    }
    for route in &routes {
        for segment in &route.segments {
            max_x = max_x.max(segment.x + segment.w + PAD);
            max_y = max_y.max(segment.y + segment.h + PAD);
        }
        if let Some(label) = &route.label {
            max_x = max_x.max(label.x + label.width + PAD);
            max_y = max_y.max(label.y + 14.0 + PAD);
        }
        max_x = max_x.max(route.arrow.x + 12.0 + PAD);
        max_y = max_y.max(route.arrow.y + 12.0 + PAD);
    }
    GraphLayout {
        width: max_x,
        height: max_y,
        nodes: positions,
        edges: routes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clevis_ui::UiTone;

    fn node(id: &str) -> UiGraphNode {
        UiGraphNode {
            id: id.into(),
            label: id.into(),
            subtitle: None,
            badge: None,
            badge_tone: UiTone::Neutral,
            action: "admin.select".into(),
            payload: None,
            selected: false,
            disabled: false,
        }
    }

    fn edge(from: &str, to: &str, label: &str) -> UiGraphEdge {
        UiGraphEdge {
            from: from.into(),
            to: to.into(),
            label: Some(label.into()),
            tone: UiTone::Neutral,
        }
    }

    #[test]
    fn places_dependers_above_dependencies_with_down_arrows() {
        let nodes = vec![node("consumer"), node("provider")];
        let edges = vec![edge("consumer", "provider", "/demo/b")];
        let layout = layout_graph(&nodes, &edges);
        assert!(layout.nodes[0].y < layout.nodes[1].y);
        assert_eq!(layout.edges.len(), 1);
        assert_eq!(layout.edges[0].arrow.direction, ArrowDirection::Down);
        assert!(layout.edges[0].label.is_some());
        assert!(layout.width >= layout.nodes[0].x + NODE_WIDTH);
    }

    #[test]
    fn routes_cycles_between_adjacent_nodes_horizontally() {
        let nodes = vec![node("a"), node("b")];
        let edges = vec![edge("a", "b", "/ui"), edge("b", "a", "/ui/bridge")];
        let layout = layout_graph(&nodes, &edges);
        assert_eq!(layout.nodes[0].y, layout.nodes[1].y);
        assert_ne!(layout.nodes[0].x, layout.nodes[1].x);
        let directions: Vec<ArrowDirection> = layout
            .edges
            .iter()
            .map(|edge| edge.arrow.direction)
            .collect();
        assert!(directions.contains(&ArrowDirection::Right));
        assert!(directions.contains(&ArrowDirection::Left));
        let labels: Vec<&GraphLabelPos> = layout
            .edges
            .iter()
            .filter_map(|edge| edge.label.as_ref())
            .collect();
        assert_eq!(labels.len(), 2);
        assert_ne!(labels[0].y, labels[1].y);
        assert!(layout.edges.iter().all(|edge| edge
            .segments
            .iter()
            .all(|segment| segment.w > 0.0 && segment.h > 0.0)));
    }

    #[test]
    fn preserves_edge_tone_in_routes() {
        let nodes = vec![node("consumer"), node("provider")];
        let mut danger = edge("consumer", "provider", "/missing");
        danger.tone = UiTone::Danger;
        let layout = layout_graph(&nodes, &[danger]);
        assert_eq!(layout.edges.len(), 1);
        assert_eq!(layout.edges[0].tone, UiTone::Danger);
    }

    #[test]
    fn lays_out_isolated_nodes_compactly() {
        let layout = layout_graph(&[node("only")], &[]);
        assert_eq!(layout.width, PAD * 2.0 + NODE_WIDTH);
        assert_eq!(layout.height, PAD * 2.0 + NODE_HEIGHT);
        assert!(layout.edges.is_empty());
    }
}
