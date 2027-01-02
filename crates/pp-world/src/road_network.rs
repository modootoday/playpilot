//! Bounded authored endpoint graph. Only explicit shared X/Z vertices join chains.
//! Horizontal lengths are not terrain or navigation certificates.
use std::{cmp::Ordering, collections::BinaryHeap};
const MAX_OCCURRENCES: usize = 65_536;
const MAX_WORK: usize = MAX_OCCURRENCES * 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoadNetworkError {
    InvalidInput,
    Capacity,
    UnknownEndpoint,
    Disconnected,
    ArithmeticOverflow,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoadNetworkLimits {
    /// Maximum raw point occurrences, bounding constructor allocation and sorting.
    pub max_occurrences: usize,
    /// Maximum adjacency entries examined by one route search, not CPU time or constructor sorting.
    pub max_work: usize,
    pub max_route_points: usize,
}
#[derive(Debug, Clone, PartialEq)]
pub struct RoadRoute {
    pub points: Vec<[f64; 2]>,
    pub horizontal_length: f64,
    pub examined_edges: usize,
}
#[derive(Debug, Clone)]
pub struct RoadNetwork {
    nodes: Vec<[f64; 2]>,
    edges: Vec<(usize, usize)>,
    adjacency: Vec<Vec<(usize, f64)>>,
    components: Vec<usize>,
    component_count: usize,
    occurrences: usize,
    limits: RoadNetworkLimits,
}
fn canonical(p: [f64; 2]) -> [f64; 2] {
    p.map(|v| if v == 0. { 0. } else { v })
}
fn point_order(a: &[f64; 2], b: &[f64; 2]) -> Ordering {
    a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1]))
}
#[derive(Clone, Copy, Debug)]
struct QueueEntry {
    cost: f64,
    node: usize,
}
impl PartialEq for QueueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cost.to_bits() == other.cost.to_bits() && self.node == other.node
    }
}
impl Eq for QueueEntry {}
impl Ord for QueueEntry {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .cost
            .total_cmp(&self.cost)
            .then_with(|| other.node.cmp(&self.node))
    }
}
impl PartialOrd for QueueEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl RoadNetwork {
    /// Immutable undirected graph from explicit chains, exact finite X/Z keys.
    /// Signed zero canonicalized; dense IDs stable for identical key sets.
    pub fn from_chains(
        chains: &[&[[f64; 2]]],
        limits: RoadNetworkLimits,
    ) -> Result<Self, RoadNetworkError> {
        use RoadNetworkError::*;
        if limits.max_occurrences == 0
            || limits.max_work == 0
            || limits.max_route_points == 0
            || limits.max_occurrences > MAX_OCCURRENCES
            || limits.max_work > MAX_WORK
            || limits.max_route_points > MAX_OCCURRENCES
        {
            return Err(Capacity);
        }
        if chains.is_empty() {
            return Err(InvalidInput);
        }
        // Bound the outer collection before iterating its contents.
        if chains.len() > limits.max_occurrences / 2 {
            return Err(Capacity);
        }
        if chains.iter().any(|c| c.len() < 2) {
            return Err(InvalidInput);
        }
        let occurrences = chains
            .iter()
            .try_fold(0usize, |n, c| n.checked_add(c.len()))
            .ok_or(Capacity)?;
        if occurrences > limits.max_occurrences {
            return Err(Capacity);
        }
        let mut nodes = Vec::with_capacity(occurrences);
        for chain in chains {
            for &p in *chain {
                if !p.iter().all(|v| v.is_finite()) {
                    return Err(InvalidInput);
                }
                nodes.push(canonical(p));
            }
        }
        nodes.sort_unstable_by(point_order);
        nodes.dedup();
        let id = |p| {
            nodes
                .binary_search_by(|n| point_order(n, &canonical(p)))
                .map_err(|_| InvalidInput)
        };
        let mut edges = Vec::with_capacity(occurrences);
        for chain in chains {
            for seg in chain.windows(2) {
                let a = id(seg[0])?;
                let b = id(seg[1])?;
                if a == b {
                    return Err(InvalidInput);
                }
                edges.push((a.min(b), a.max(b)));
            }
        }
        edges.sort_unstable();
        edges.dedup();
        let mut adjacency = vec![Vec::new(); nodes.len()];
        for &(a, b) in &edges {
            let p = nodes[a];
            let q = nodes[b];
            let w = (p[0] - q[0]).hypot(p[1] - q[1]);
            if !w.is_finite() {
                return Err(ArithmeticOverflow);
            }
            if w <= 0. {
                return Err(InvalidInput);
            }
            adjacency[a].push((b, w));
            adjacency[b].push((a, w));
        }
        for row in &mut adjacency {
            row.sort_unstable_by_key(|e| e.0);
        }
        let mut components = vec![usize::MAX; nodes.len()];
        let mut component_count = 0;
        let mut pending = Vec::new();
        for i in 0..nodes.len() {
            if components[i] != usize::MAX {
                continue;
            }
            components[i] = component_count;
            pending.push(i);
            while let Some(v) = pending.pop() {
                for &(j, _) in &adjacency[v] {
                    if components[j] == usize::MAX {
                        components[j] = component_count;
                        pending.push(j);
                    }
                }
            }
            component_count += 1;
        }
        Ok(Self {
            nodes,
            edges,
            adjacency,
            components,
            component_count,
            occurrences,
            limits,
        })
    }
    pub fn nodes(&self) -> &[[f64; 2]] {
        &self.nodes
    }
    pub fn edges(&self) -> &[(usize, usize)] {
        &self.edges
    }
    pub fn components(&self) -> &[usize] {
        &self.components
    }
    pub fn component_count(&self) -> usize {
        self.component_count
    }
    pub fn point_occurrences(&self) -> usize {
        self.occurrences
    }

    /// Deterministic minimum finite horizontal path, sorted neighbor/key ties.
    /// Equal costs retain first predecessor. Settled predecessors prevent cycles
    /// even if a positive addition rounds equal. Overflowing alternatives are
    /// skipped; connected topology without any finite path returns overflow.
    pub fn shortest_route(
        &self,
        start: [f64; 2],
        goal: [f64; 2],
    ) -> Result<RoadRoute, RoadNetworkError> {
        use RoadNetworkError::*;
        let key = |p: [f64; 2]| {
            if !p.iter().all(|v| v.is_finite()) {
                return Err(InvalidInput);
            }
            self.nodes
                .binary_search_by(|q| point_order(q, &canonical(p)))
                .map_err(|_| UnknownEndpoint)
        };
        let start = key(start)?;
        let goal = key(goal)?;
        if self.components[start] != self.components[goal] {
            return Err(Disconnected);
        }
        let n = self.nodes.len();
        let mut costs = vec![f64::INFINITY; n];
        let mut prev = vec![None; n];
        let mut settled = vec![false; n];
        let mut heap = BinaryHeap::new();
        costs[start] = 0.;
        heap.push(QueueEntry {
            cost: 0.,
            node: start,
        });
        let mut examined = 0usize;
        while let Some(QueueEntry { cost, node }) = heap.pop() {
            if settled[node] || cost != costs[node] {
                continue;
            }
            settled[node] = true;
            if node == goal {
                let mut points = Vec::new();
                let mut v = goal;
                loop {
                    if points.len() >= self.limits.max_route_points || points.len() >= n {
                        return Err(Capacity);
                    }
                    points.push(self.nodes[v]);
                    if v == start {
                        break;
                    }
                    v = prev[v].ok_or(InvalidInput)?;
                }
                points.reverse();
                return Ok(RoadRoute {
                    points,
                    horizontal_length: cost,
                    examined_edges: examined,
                });
            }
            for &(next, w) in &self.adjacency[node] {
                if examined >= self.limits.max_work {
                    return Err(Capacity);
                }
                examined += 1;
                if settled[next] {
                    continue;
                }
                let candidate = cost + w;
                if candidate.is_finite() && candidate < costs[next] {
                    costs[next] = candidate;
                    prev[next] = Some(node);
                    heap.push(QueueEntry {
                        cost: candidate,
                        node: next,
                    });
                }
            }
        }
        Err(ArithmeticOverflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn limits(n: usize) -> RoadNetworkLimits {
        RoadNetworkLimits {
            max_occurrences: n,
            max_work: 128,
            max_route_points: n,
        }
    }
    #[test]
    fn exact_topology_and_deterministic_routes() {
        let main = [[-4., 0.], [4., 0.]];
        let split = [[-4., 0.], [0., 0.], [4., 0.]];
        let branch = [[0., -3.], [0., 0.]];
        let cross = [[0., -3.], [0., 3.]];
        let cross_split = [[0., -3.], [-0., 0.], [0., 3.]];
        for (chains, goal) in [
            ([&main[..], &branch[..]], branch[0]),
            ([&main[..], &cross[..]], cross[1]),
        ] {
            let g = RoadNetwork::from_chains(&chains, limits(8)).unwrap();
            assert_eq!(g.component_count(), 2);
            assert_eq!(
                g.shortest_route(main[0], goal),
                Err(RoadNetworkError::Disconnected)
            );
        }
        for (chains, goal) in [
            ([&split[..], &branch[..]], branch[0]),
            ([&split[..], &cross_split[..]], cross[1]),
        ] {
            let g = RoadNetwork::from_chains(&chains, limits(8)).unwrap();
            assert_eq!(g.component_count(), 1);
            let r = g.shortest_route(main[0], goal).unwrap();
            assert_eq!(r.points, vec![main[0], [0., 0.], goal]);
            assert_eq!(r.horizontal_length, 7.);
        }
        let rev = [[4., 0.], [-4., 0.]];
        let g = RoadNetwork::from_chains(&[&main, &rev], limits(4)).unwrap();
        assert_eq!(g.edges(), &[(0, 1)]);
        assert_eq!(g.point_occurrences(), 4);
        assert!(matches!(
            RoadNetwork::from_chains(&[&main, &rev], limits(3)),
            Err(RoadNetworkError::Capacity)
        ));
        let seam0 = [[-1., -1.], [-0., 0.]];
        let seam1 = [[0., -0.], [1., 1.]];
        let seam2 = [[f64::from_bits(1), 0.], [1., 1.]];
        assert!(
            RoadNetwork::from_chains(&[&seam0, &seam1], limits(4))
                .unwrap()
                .shortest_route(seam0[0], seam1[1])
                .is_ok()
        );
        assert_eq!(
            RoadNetwork::from_chains(&[&seam0, &seam2], limits(4))
                .unwrap()
                .shortest_route(seam0[0], seam2[1]),
            Err(RoadNetworkError::Disconnected)
        );
        let a = [[0., 0.], [1., -1.], [2., 0.]];
        let b = [[0., 0.], [1., 1.], [2., 0.]];
        let ar = [a[2], a[1], a[0]];
        let br = [b[2], b[1], b[0]];
        let g = RoadNetwork::from_chains(&[&a, &b], limits(8)).unwrap();
        let g2 = RoadNetwork::from_chains(&[&br, &ar], limits(8)).unwrap();
        assert_eq!(g.nodes(), g2.nodes());
        assert_eq!(g.edges(), g2.edges());
        assert_eq!(g.components(), g2.components());
        assert_eq!(
            g.shortest_route(a[0], a[2]).unwrap(),
            g2.shortest_route(a[0], a[2]).unwrap()
        );
        assert_eq!(g.shortest_route(a[0], a[2]).unwrap().points, a);
        assert_eq!(g.shortest_route(a[0], a[0]).unwrap().points, vec![a[0]]);
        assert_eq!(
            g.shortest_route(a[0], [9., 9.]),
            Err(RoadNetworkError::UnknownEndpoint)
        );
        assert_eq!(
            g.shortest_route(a[0], [f64::NAN, 0.]),
            Err(RoadNetworkError::InvalidInput)
        );
        let cap = RoadNetworkLimits {
            max_route_points: 2,
            ..limits(8)
        };
        assert_eq!(
            RoadNetwork::from_chains(&[&a, &b], cap)
                .unwrap()
                .shortest_route(a[0], a[2]),
            Err(RoadNetworkError::Capacity)
        );
        let cap = RoadNetworkLimits {
            max_work: 1,
            ..limits(8)
        };
        assert_eq!(
            RoadNetwork::from_chains(&[&a, &b], cap)
                .unwrap()
                .shortest_route(a[0], a[2]),
            Err(RoadNetworkError::Capacity)
        );
    }
    #[test]
    fn finite_route_survives_overflow_and_rounded_equal_edges() {
        // Reaching the positive extreme from the negative extreme through the
        // origin requires an unrepresentable sum, but the nearby goal is valid.
        let a = [[-1e308, 0.], [0., 0.], [1e308, 0.]];
        let b = [[-1e308, 0.], [-1e308, 1.]];
        let g = RoadNetwork::from_chains(&[&a, &b], limits(8)).unwrap();
        assert_eq!(g.shortest_route(a[0], b[1]).unwrap().horizontal_length, 1.);
        assert_eq!(
            g.shortest_route(a[0], a[2]),
            Err(RoadNetworkError::ArithmeticOverflow)
        );
        let c = [[0., 0.], [1e308, 0.], [1e308, 1.], [1e308, 2.]];
        let g = RoadNetwork::from_chains(&[&c], limits(8)).unwrap();
        let r = g.shortest_route(c[0], c[3]).unwrap();
        assert_eq!(r.points, c);
        assert_eq!(r.horizontal_length, 1e308);
        // Overflowing branch is visited before a finite goal and does not abort.
        let branch = [[0., 0.], [-1e308, 0.], [-1e308, 1e308]];
        let goal = [[0., 0.], [1.5e308, 0.]];
        let g = RoadNetwork::from_chains(&[&branch, &goal], limits(8)).unwrap();
        assert_eq!(
            g.shortest_route(goal[0], goal[1])
                .unwrap()
                .horizontal_length,
            1.5e308
        );
        let bad = [[-f64::MAX, 0.], [f64::MAX, 0.]];
        assert!(matches!(
            RoadNetwork::from_chains(&[&bad], limits(2)),
            Err(RoadNetworkError::ArithmeticOverflow)
        ));
        let collapsed = [[-0., 0.], [0., -0.]];
        assert!(matches!(
            RoadNetwork::from_chains(&[&collapsed], limits(2)),
            Err(RoadNetworkError::InvalidInput)
        ));
    }
}
