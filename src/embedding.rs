//! Exact metric range search over unit embeddings. No approximate recall loss.
use crate::job::ScanContext;
struct Node {
    owner: usize,
    radius: f64,
    near: Option<usize>,
    far: Option<usize>,
}
pub struct Index {
    vectors: Vec<Vec<f64>>,
    nodes: Vec<Node>,
    root: Option<usize>,
}
fn distance(a: &[f64], b: &[f64]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f64>()
        .sqrt()
}
fn normalize(vector: &[f64]) -> Result<Vec<f64>, String> {
    let norm = vector.iter().map(|v| v * v).sum::<f64>().sqrt();
    if vector.is_empty() || !norm.is_finite() || norm <= 1e-12 {
        return Err("Invalid embedding norm".into());
    }
    Ok(vector.iter().map(|v| v / norm).collect())
}
impl Index {
    pub fn new(vectors: Vec<Vec<f64>>, ctx: &ScanContext<'_>) -> Result<Self, String> {
        let vectors = vectors
            .iter()
            .map(|v| normalize(v))
            .collect::<Result<Vec<_>, _>>()?;
        if vectors
            .windows(2)
            .any(|pair| pair[0].len() != pair[1].len())
        {
            return Err("Embedding dimensions differ".into());
        }
        let mut result = Self {
            vectors,
            nodes: Vec::new(),
            root: None,
        };
        result.root = result.build((0..result.vectors.len()).collect(), ctx)?;
        Ok(result)
    }
    fn build(
        &mut self,
        mut owners: Vec<usize>,
        ctx: &ScanContext<'_>,
    ) -> Result<Option<usize>, String> {
        ctx.check()?;
        let Some(owner) = owners.pop() else {
            return Ok(None);
        };
        let mut ranked = Vec::with_capacity(owners.len());
        for index in owners {
            ctx.check()?;
            ranked.push((distance(&self.vectors[owner], &self.vectors[index]), index));
        }
        ranked.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let middle = ranked.len() / 2;
        let radius = ranked.get(middle).map_or(0.0, |p| p.0);
        let index = self.nodes.len();
        self.nodes.push(Node {
            owner,
            radius,
            near: None,
            far: None,
        });
        let near = self.build(ranked[..middle].iter().map(|p| p.1).collect(), ctx)?;
        let far = self.build(ranked[middle..].iter().map(|p| p.1).collect(), ctx)?;
        self.nodes[index].near = near;
        self.nodes[index].far = far;
        Ok(Some(index))
    }
    pub fn within(
        &self,
        owner: usize,
        tolerance: f64,
        ctx: &ScanContext<'_>,
    ) -> Result<Vec<usize>, String> {
        if !tolerance.is_finite()
            || !(0.0..=2.0).contains(&tolerance)
            || owner >= self.vectors.len()
        {
            return Err("Invalid embedding query".into());
        }
        let radius = (2.0 * tolerance).sqrt() + 1e-9;
        let mut pending: Vec<_> = self.root.into_iter().collect();
        let mut found = Vec::new();
        while let Some(index) = pending.pop() {
            ctx.check()?;
            let node = &self.nodes[index];
            let d = distance(&self.vectors[owner], &self.vectors[node.owner]);
            if d <= radius {
                found.push(node.owner);
            }
            if d - radius <= node.radius {
                pending.extend(node.near);
            }
            if d + radius >= node.radius {
                pending.extend(node.far);
            }
        }
        found.sort_unstable();
        Ok(found)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metric_candidates_cover_exhaustive_cosine_matches() {
        let ctx = ScanContext::default();
        let mut seed = 7u64;
        let vectors: Vec<Vec<f64>> = (0..80)
            .map(|_| {
                (0..32)
                    .map(|_| {
                        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                        ((seed >> 32) as i32) as f64 / i32::MAX as f64
                    })
                    .collect()
            })
            .collect();
        let index = Index::new(vectors, &ctx).unwrap();
        for tolerance in [0.0, 0.01, 0.2, 0.8, 1.0, 2.0] {
            for owner in 0..80 {
                let found = index.within(owner, tolerance, &ctx).unwrap();
                for other in 0..80 {
                    let cosine = index.vectors[owner]
                        .iter()
                        .zip(&index.vectors[other])
                        .map(|(a, b)| a * b)
                        .sum::<f64>();
                    if 1.0 - cosine <= tolerance {
                        assert!(
                            found.contains(&other),
                            "missing {owner}/{other}/{tolerance}"
                        );
                    }
                }
            }
        }
        ctx.cancel.cancel();
        assert!(index.within(0, 0.1, &ctx).is_err());
    }
    #[test]
    fn duplicates_and_radius_boundaries_survive_partitioning() {
        let ctx = ScanContext::default();
        let index = Index::new(
            vec![
                vec![1.0, 0.0],
                vec![3.0, 0.0],
                vec![0.0, 1.0],
                vec![-1.0, 0.0],
            ],
            &ctx,
        )
        .unwrap();
        assert_eq!(index.within(0, 0.0, &ctx).unwrap(), vec![0, 1]);
        assert_eq!(index.within(0, 1.0, &ctx).unwrap(), vec![0, 1, 2]);
        assert!(Index::new(vec![vec![0.0]], &ctx).is_err());
    }
}
