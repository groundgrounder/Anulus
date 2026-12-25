//! Phase 1 · 贪心破环（Eades–Lin–Smyth 启发式）。
//!
//! 反复剥离汇点（放入右序列）与源点（放入左序列），无源无汇时取出度减入度
//! 最大的节点；平局一律取源码序号最小者，保证同一输入永远得到同一线性序。
//! 线性序中自右向左的弧即为需要逻辑反转的回边——回边只被标记反转、不被丢弃，
//! 仍作为一等公民参与分层、交叉最小化、坐标分配与布线。
//!
//! 反转只发生在强连通分量内部：每个分量比较贪心反馈边集与源码声明序反馈边集，
//! 取更少者（平局取声明序，尊重作者书写的主流程方向）。

const EPS: f64 = 1e-9;

/// 返回每个节点在线性序中的位置。`arcs` 为 `(from, to, weight)`，自环被忽略。
pub(super) fn greedy_linear_order(count: usize, arcs: &[(usize, usize, f64)]) -> Vec<usize> {
    let mut out_w = vec![0.0_f64; count];
    let mut in_w = vec![0.0_f64; count];
    let mut outs = vec![Vec::new(); count];
    let mut ins = vec![Vec::new(); count];
    for &(from, to, weight) in arcs {
        if from == to || from >= count || to >= count {
            continue;
        }
        out_w[from] += weight;
        in_w[to] += weight;
        outs[from].push((to, weight));
        ins[to].push((from, weight));
    }
    let mut removed = vec![false; count];
    let mut left = Vec::with_capacity(count);
    let mut right = Vec::with_capacity(count);
    let mut remaining = count;
    let take = |node: usize, removed: &mut [bool], out_w: &mut [f64], in_w: &mut [f64]| {
        removed[node] = true;
        for &(to, weight) in &outs[node] {
            in_w[to] -= weight;
        }
        for &(from, weight) in &ins[node] {
            out_w[from] -= weight;
        }
    };
    while remaining > 0 {
        let mut progressed = true;
        while progressed && remaining > 0 {
            progressed = false;
            if let Some(node) = (0..count).find(|&n| !removed[n] && out_w[n] <= EPS) {
                right.push(node);
                take(node, &mut removed, &mut out_w, &mut in_w);
                remaining -= 1;
                progressed = true;
                continue;
            }
            if let Some(node) = (0..count).find(|&n| !removed[n] && in_w[n] <= EPS) {
                left.push(node);
                take(node, &mut removed, &mut out_w, &mut in_w);
                remaining -= 1;
                progressed = true;
            }
        }
        if remaining == 0 {
            break;
        }
        let node = (0..count)
            .filter(|&n| !removed[n])
            .max_by(|&a, &b| {
                (out_w[a] - in_w[a])
                    .total_cmp(&(out_w[b] - in_w[b]))
                    .then(b.cmp(&a))
            })
            .expect("remaining node");
        left.push(node);
        take(node, &mut removed, &mut out_w, &mut in_w);
        remaining -= 1;
    }
    let mut position = vec![0usize; count];
    for (index, node) in left.into_iter().chain(right.into_iter().rev()).enumerate() {
        position[node] = index;
    }
    position
}

/// 对每条边给出是否逻辑反转；自环恒为 `false`（由自环处理器单独布线）。
///
/// 只有落在同一强连通分量内的边才可能反转。每个分量分别求两份候选反馈边集：
/// ELK 贪心线性序（优先反转出入度差有利的少数边）与源码声明序（作者意图）；
/// 取反转边数更少者，平局取源码声明序。
pub(super) fn reversed_edges(count: usize, edges: &[(usize, usize)]) -> Vec<bool> {
    let component = strongly_connected(count, edges);
    let mut reversed = vec![false; edges.len()];
    let mut members: Vec<Vec<usize>> = Vec::new();
    for node in 0..count {
        let id = component[node];
        if members.len() <= id {
            members.resize(id + 1, Vec::new());
        }
        members[id].push(node);
    }
    for nodes in members.iter().filter(|nodes| nodes.len() > 1) {
        let id = component[nodes[0]];
        let mut local = vec![usize::MAX; count];
        for (index, node) in nodes.iter().enumerate() {
            local[*node] = index;
        }
        let inner: Vec<usize> = (0..edges.len())
            .filter(|index| {
                let (a, b) = edges[*index];
                a != b && component[a] == id && component[b] == id
            })
            .collect();
        let arcs: Vec<(usize, usize, f64)> = inner
            .iter()
            .map(|index| (local[edges[*index].0], local[edges[*index].1], 1.0))
            .collect();
        let position = greedy_linear_order(nodes.len(), &arcs);
        let greedy: Vec<bool> = arcs
            .iter()
            .map(|&(a, b, _)| position[a] > position[b])
            .collect();
        let declared: Vec<bool> = inner
            .iter()
            .map(|index| edges[*index].0 > edges[*index].1)
            .collect();
        let pick =
            if greedy.iter().filter(|r| **r).count() < declared.iter().filter(|r| **r).count() {
                greedy
            } else {
                declared
            };
        for (index, flag) in inner.iter().zip(pick) {
            reversed[*index] = flag;
        }
    }
    reversed
}

/// 迭代式 Tarjan 强连通分量；分量编号按完成顺序。
fn strongly_connected(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    let mut adjacency = vec![Vec::new(); count];
    for &(a, b) in edges {
        if a < count && b < count {
            adjacency[a].push(b);
        }
    }
    let mut index = vec![usize::MAX; count];
    let mut low = vec![0usize; count];
    let mut on_stack = vec![false; count];
    let mut stack = Vec::new();
    let mut component = vec![usize::MAX; count];
    let mut next_index = 0usize;
    let mut next_component = 0usize;
    for start in 0..count {
        if index[start] != usize::MAX {
            continue;
        }
        let mut work: Vec<(usize, usize)> = vec![(start, 0)];
        index[start] = next_index;
        low[start] = next_index;
        next_index += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&(node, cursor)) = work.last() {
            if cursor < adjacency[node].len() {
                let next = adjacency[node][cursor];
                if let Some(top) = work.last_mut() {
                    top.1 += 1;
                }
                if index[next] == usize::MAX {
                    index[next] = next_index;
                    low[next] = next_index;
                    next_index += 1;
                    stack.push(next);
                    on_stack[next] = true;
                    work.push((next, 0));
                } else if on_stack[next] {
                    low[node] = low[node].min(index[next]);
                }
            } else {
                work.pop();
                if let Some(&(parent, _)) = work.last() {
                    low[parent] = low[parent].min(low[node]);
                }
                if low[node] == index[node] {
                    while let Some(member) = stack.pop() {
                        on_stack[member] = false;
                        component[member] = next_component;
                        if member == node {
                            break;
                        }
                    }
                    next_component += 1;
                }
            }
        }
    }
    component
}
