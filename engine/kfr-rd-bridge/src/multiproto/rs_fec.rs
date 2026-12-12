//! Systematic Cauchy Reed–Solomon over GF(256), polynomial 0x11d.

pub const MAX_DATA_SHARDS: usize = 64;
pub const MAX_PARITY_SHARDS: usize = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FecError {
    InvalidShards,
    InsufficientShards,
}

#[derive(Clone, Copy)]
pub struct ReedSolomon {
    data: usize,
    parity: usize,
}

impl ReedSolomon {
    pub fn new(data: usize, parity: usize) -> Result<Self, FecError> {
        if !(1..=MAX_DATA_SHARDS).contains(&data) || parity > MAX_PARITY_SHARDS {
            return Err(FecError::InvalidShards);
        }
        Ok(Self { data, parity })
    }

    pub fn encode(&self, shards: &[Vec<u8>]) -> Result<Vec<Vec<u8>>, FecError> {
        let size = shards.first().ok_or(FecError::InvalidShards)?.len();
        if shards.len() != self.data || size == 0 || shards.iter().any(|s| s.len() != size) {
            return Err(FecError::InvalidShards);
        }
        Ok((0..self.parity)
            .map(|row| {
                let mut output = vec![0; size];
                for (column, shard) in shards.iter().enumerate() {
                    add_scaled(&mut output, shard, coefficient(row, column));
                }
                output
            })
            .collect())
    }

    pub fn recover(&self, shards: &mut [Option<Vec<u8>>]) -> Result<usize, FecError> {
        if shards.len() != self.data + self.parity {
            return Err(FecError::InvalidShards);
        }
        let size = shards
            .iter()
            .flatten()
            .next()
            .ok_or(FecError::InsufficientShards)?
            .len();
        if size == 0 || shards.iter().flatten().any(|s| s.len() != size) {
            return Err(FecError::InvalidShards);
        }
        let missing: Vec<_> = (0..self.data)
            .filter(|&idx| shards[idx].is_none())
            .collect();
        let count = missing.len();
        if count == 0 {
            return Ok(0);
        }
        let mut equations = Vec::with_capacity(count);
        let mut rhs = Vec::with_capacity(count);
        // 已收到的源分片直接从方程右侧消去，仅对缺失列做高斯消元。
        for (row, parity) in shards[self.data..].iter().enumerate() {
            let Some(parity) = parity else { continue };
            let mut output = parity.clone();
            for (column, shard) in shards[..self.data].iter().enumerate() {
                if let Some(shard) = shard {
                    add_scaled(&mut output, shard, coefficient(row, column));
                }
            }
            equations.push(
                missing
                    .iter()
                    .map(|&column| coefficient(row, column))
                    .collect(),
            );
            rhs.push(output);
            if rhs.len() == count {
                break;
            }
        }
        if rhs.len() != count {
            return Err(FecError::InsufficientShards);
        }
        solve(&mut equations, &mut rhs)?;
        for (column, shard) in missing.into_iter().zip(rhs) {
            shards[column] = Some(shard);
        }
        Ok(count)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RecoveryCounter {
    recovered: u64,
    lost: u64,
}

impl RecoveryCounter {
    pub fn record(&mut self, lost: usize, recovered: usize) {
        self.recovered += recovered as u64;
        self.lost += lost as u64;
    }

    pub fn rate(self) -> f64 {
        if self.lost == 0 {
            0.0
        } else {
            self.recovered as f64 / self.lost as f64
        }
    }
}

fn solve(matrix: &mut [Vec<u8>], rhs: &mut [Vec<u8>]) -> Result<(), FecError> {
    for column in 0..matrix.len() {
        let pivot = (column..matrix.len())
            .find(|&row| matrix[row][column] != 0)
            .ok_or(FecError::InvalidShards)?;
        matrix.swap(column, pivot);
        rhs.swap(column, pivot);
        let scale = inverse(matrix[column][column]);
        for value in matrix[column][column..].iter_mut().chain(&mut rhs[column]) {
            *value = multiply(*value, scale);
        }
        for row in 0..matrix.len() {
            if row == column || matrix[row][column] == 0 {
                continue;
            }
            let factor = matrix[row][column];
            let (target, pivot) = distinct_rows(matrix, row, column);
            add_scaled(&mut target[column..], &pivot[column..], factor);
            let (target, pivot) = distinct_rows(rhs, row, column);
            add_scaled(target, pivot, factor);
        }
    }
    Ok(())
}

fn distinct_rows(rows: &mut [Vec<u8>], target: usize, pivot: usize) -> (&mut [u8], &[u8]) {
    if target < pivot {
        let (left, right) = rows.split_at_mut(pivot);
        (&mut left[target], &right[0])
    } else {
        let (left, right) = rows.split_at_mut(target);
        (&mut right[0], &left[pivot])
    }
}

fn coefficient(row: usize, column: usize) -> u8 {
    inverse(row as u8 ^ (MAX_PARITY_SHARDS + column) as u8)
}

const fn tables() -> ([u8; 512], [u8; 256]) {
    let (mut exp, mut log) = ([0; 512], [0; 256]);
    let mut exponent = 0;
    let mut value = 1;
    while exponent < 512 {
        exp[exponent] = value as u8;
        if exponent < 255 {
            log[value] = exponent as u8;
        }
        value <<= 1;
        if value & 256 != 0 {
            value ^= 0x11d;
        }
        exponent += 1;
    }
    (exp, log)
}

const TABLES: ([u8; 512], [u8; 256]) = tables();

fn inverse(value: u8) -> u8 {
    TABLES.0[255 - usize::from(TABLES.1[usize::from(value)])]
}

fn multiply(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    TABLES.0[usize::from(TABLES.1[a as usize]) + usize::from(TABLES.1[b as usize])]
}

fn add_scaled(target: &mut [u8], source: &[u8], factor: u8) {
    for (target, source) in target.iter_mut().zip(source) {
        *target ^= multiply(*source, factor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovers_every_loss_count_with_nonconsecutive_erasures() {
        for (k, r, size) in [(4, 3, 1), (16, 8, 257), (64, 32, 1_201)] {
            let codec = ReedSolomon::new(k, r).unwrap();
            let source: Vec<Vec<u8>> = (0..k)
                .map(|row| {
                    (0..size)
                        .map(|col| (row * 71 + col * 97 + row * col) as u8)
                        .collect()
                })
                .collect();
            let parity = codec.encode(&source).unwrap();
            for loss in 1..=r {
                let mut shards: Vec<_> = source.iter().chain(&parity).cloned().map(Some).collect();
                for i in 0..loss {
                    shards[(i * 7 + loss) % k] = None;
                }
                for i in loss..r {
                    shards[k + (i * 7 + 1) % r] = None;
                }
                assert_eq!(codec.recover(&mut shards), Ok(loss));
                assert!(
                    shards[..k]
                        .iter()
                        .zip(&source)
                        .all(|(a, b)| a.as_ref() == Some(b))
                );
            }
        }
    }

    #[test]
    fn refuses_incomplete_and_mismatched_shards() {
        let codec = ReedSolomon::new(2, 1).unwrap();
        assert_eq!(
            codec.encode(&[vec![1], vec![2, 3]]),
            Err(FecError::InvalidShards)
        );
        assert_eq!(
            codec.recover(&mut [None, None, Some(vec![1])]),
            Err(FecError::InsufficientShards)
        );
    }
}
