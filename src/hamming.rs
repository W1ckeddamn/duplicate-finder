//! Exact BK-tree range queries; sorted results preserve the legacy greedy order.
use crate::job::ScanContext;
use std::collections::BTreeMap;
struct Node {
    hash: u64,
    owners: Vec<usize>,
    edges: BTreeMap<u32, usize>,
}
pub struct Index {
    nodes: Vec<Node>,
}
impl Index {
    pub fn new(
        hashes: impl IntoIterator<Item = u64>,
        ctx: &ScanContext<'_>,
    ) -> Result<Self, String> {
        let mut result = Self { nodes: Vec::new() };
        for (index, hash) in hashes.into_iter().enumerate() {
            ctx.check()?;
            if result.nodes.is_empty() {
                result.nodes.push(Node {
                    hash,
                    owners: vec![index],
                    edges: BTreeMap::new(),
                });
                continue;
            }
            let mut node = 0;
            loop {
                ctx.check()?;
                let distance = (result.nodes[node].hash ^ hash).count_ones();
                if distance == 0 {
                    result.nodes[node].owners.push(index);
                    break;
                }
                if let Some(&next) = result.nodes[node].edges.get(&distance) {
                    node = next;
                } else {
                    let next = result.nodes.len();
                    result.nodes[node].edges.insert(distance, next);
                    result.nodes.push(Node {
                        hash,
                        owners: vec![index],
                        edges: BTreeMap::new(),
                    });
                    break;
                }
            }
        }
        Ok(result)
    }
    pub fn within(
        &self,
        hash: u64,
        threshold: u32,
        ctx: &ScanContext<'_>,
    ) -> Result<Vec<usize>, String> {
        let mut found = Vec::new();
        let mut pending = if self.nodes.is_empty() {
            vec![]
        } else {
            vec![0]
        };
        while let Some(index) = pending.pop() {
            ctx.check()?;
            let node = &self.nodes[index];
            let distance = (hash ^ node.hash).count_ones();
            if distance <= threshold {
                found.extend(&node.owners);
            }
            pending.extend(
                node.edges
                    .range(distance.saturating_sub(threshold)..=distance.saturating_add(threshold))
                    .map(|(_, i)| *i),
            );
        }
        found.sort_unstable();
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeated_hashes_share_one_node_and_preserve_all_owners() {
        let ctx = ScanContext::default();
        let index = Index::new(std::iter::repeat_n(42, 10000), &ctx).unwrap();
        assert_eq!(index.nodes.len(), 1);
        assert_eq!(
            index.within(42, 0, &ctx).unwrap(),
            (0..10000).collect::<Vec<_>>()
        );
    }
    #[test]
    fn exact_range_query_returns_original_order_and_boundaries() {
        let ctx = ScanContext::default();
        let index = Index::new([0, 1, 3, 7, u64::MAX], &ctx).unwrap();
        assert_eq!(index.within(0, 1, &ctx).unwrap(), vec![0, 1]);
        assert_eq!(index.within(0, 2, &ctx).unwrap(), vec![0, 1, 2]);
        assert_eq!(index.within(0, 64, &ctx).unwrap(), vec![0, 1, 2, 3, 4]);
        ctx.cancel.cancel();
        assert!(index.within(0, 1, &ctx).is_err());
    }
}
