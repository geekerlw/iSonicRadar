//! Pure-Rust small-matrix linear algebra & IIR biquad filters (zero external BLAS dependencies).

use std::f64::consts::PI;

/// Symmetric Jacobi eigendecomposition for small NxN matrices (N=6 or N=7).
/// Returns `(eigenvalues_ascending, eigenvectors_as_columns[row][col])`.
pub fn jacobi_eigen_symmetric<const N: usize>(mat: &[[f64; N]; N]) -> ([f64; N], [[f64; N]; N]) {
    let mut a = *mat;
    // Symmetrize input defensively
    for i in 0..N {
        for j in (i + 1)..N {
            let avg = 0.5 * (a[i][j] + a[j][i]);
            a[i][j] = avg;
            a[j][i] = avg;
        }
    }

    let mut v = [[0.0_f64; N]; N];
    for i in 0..N {
        v[i][i] = 1.0;
    }

    for _ in 0..64 {
        // Find largest off-diagonal element
        let mut p = 0;
        let mut q = 1;
        let mut max_val = 0.0_f64;
        for i in 0..N {
            for j in (i + 1)..N {
                let val = a[i][j].abs();
                if val > max_val {
                    max_val = val;
                    p = i;
                    q = j;
                }
            }
        }
        if max_val < 1e-13 {
            break;
        }

        let app = a[p][p];
        let aqq = a[q][q];
        let apq = a[p][q];
        let tau = (aqq - app) / (2.0 * apq);
        let t = if tau >= 0.0 {
            1.0 / (tau + (1.0 + tau * tau).sqrt())
        } else {
            -1.0 / (-tau + (1.0 + tau * tau).sqrt())
        };
        let c = 1.0 / (1.0 + t * t).sqrt();
        let s = t * c;

        a[p][p] = app - t * apq;
        a[q][q] = aqq + t * apq;
        a[p][q] = 0.0;
        a[q][p] = 0.0;

        for r in 0..N {
            if r != p && r != q {
                let arp = a[r][p];
                let arq = a[r][q];
                a[r][p] = c * arp - s * arq;
                a[p][r] = a[r][p];
                a[r][q] = s * arp + c * arq;
                a[q][r] = a[r][q];
            }
        }
        for r in 0..N {
            let vrp = v[r][p];
            let vrq = v[r][q];
            v[r][p] = c * vrp - s * vrq;
            v[r][q] = s * vrp + c * vrq;
        }
    }

    let mut vals = [0.0_f64; N];
    let mut order = [0usize; N];
    for i in 0..N {
        vals[i] = a[i][i];
        order[i] = i;
    }
    order.sort_by(|&i, &j| vals[i].total_cmp(&vals[j]));

    let mut sorted_vals = [0.0_f64; N];
    let mut sorted_vecs = [[0.0_f64; N]; N];
    for (new_col, &old_col) in order.iter().enumerate() {
        sorted_vals[new_col] = vals[old_col];
        for r in 0..N {
            sorted_vecs[r][new_col] = v[r][old_col];
        }
    }

    (sorted_vals, sorted_vecs)
}

/// Invert a symmetric positive-definite 6x6 matrix via Gauss-Jordan with partial pivoting.
pub fn invert_6x6(mat: &[[f64; 6]; 6]) -> [[f64; 6]; 6] {
    let mut aug = [[0.0_f64; 12]; 6];
    for i in 0..6 {
        for j in 0..6 {
            aug[i][j] = mat[i][j];
        }
        aug[i][6 + i] = 1.0;
    }

    for col in 0..6 {
        let mut pivot_row = col;
        let mut max_abs = aug[col][col].abs();
        for r in (col + 1)..6 {
            let v = aug[r][col].abs();
            if v > max_abs {
                max_abs = v;
                pivot_row = r;
            }
        }
        if pivot_row != col {
            aug.swap(col, pivot_row);
        }
        let diag = if aug[col][col].abs() < 1e-14 {
            1e-14
        } else {
            aug[col][col]
        };
        for j in 0..12 {
            aug[col][j] /= diag;
        }
        for r in 0..6 {
            if r == col {
                continue;
            }
            let factor = aug[r][col];
            for j in 0..12 {
                aug[r][j] -= factor * aug[col][j];
            }
        }
    }

    let mut inv = [[0.0_f64; 6]; 6];
    for i in 0..6 {
        for j in 0..6 {
            inv[i][j] = aug[i][6 + j];
        }
    }
    inv
}

/// Simple second-order IIR biquad section (Direct Form II Transposed).
#[derive(Debug, Clone)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    pub fn highpass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 + cos_w0) * 0.5) / a0,
            b1: -(1.0 + cos_w0) / a0,
            b2: ((1.0 + cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    pub fn lowpass(sample_rate: f64, freq_hz: f64, q: f64) -> Self {
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        Self {
            b0: ((1.0 - cos_w0) * 0.5) / a0,
            b1: (1.0 - cos_w0) / a0,
            b2: ((1.0 - cos_w0) * 0.5) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Cascaded HPF + LPF bandpass filter per channel.
#[derive(Debug, Clone)]
pub struct BandpassFilter {
    hp: Biquad,
    lp: Biquad,
}

impl BandpassFilter {
    pub fn new(sample_rate: f64, low_hz: f64, high_hz: f64) -> Self {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        Self {
            hp: Biquad::highpass(sample_rate, low_hz, q),
            lp: Biquad::lowpass(sample_rate, high_hz, q),
        }
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.hp.process(x);
        self.lp.process(y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jacobi_eigen_reconstructs_symmetric_matrix() {
        let m = [
            [4.0, 1.0, 0.5, 0.0, 0.2, -0.3],
            [1.0, 3.0, -0.4, 0.2, 0.0, 0.1],
            [0.5, -0.4, 2.5, 0.6, -0.1, 0.0],
            [0.0, 0.2, 0.6, 5.0, 0.3, -0.2],
            [0.2, 0.0, -0.1, 0.3, 1.8, 0.4],
            [-0.3, 0.1, 0.0, -0.2, 0.4, 2.2],
        ];
        let (vals, vecs) = jacobi_eigen_symmetric::<6>(&m);
        // Ascending eigenvalues
        for i in 0..5 {
            assert!(vals[i] <= vals[i + 1] + 1e-12);
        }
        // Reconstruct V * diag(vals) * V^T == m
        for i in 0..6 {
            for j in 0..6 {
                let mut sum = 0.0;
                for k in 0..6 {
                    sum += vecs[i][k] * vals[k] * vecs[j][k];
                }
                assert!((sum - m[i][j]).abs() < 1e-9);
            }
        }
    }

    #[test]
    fn invert_6x6_matches_identity() {
        let m = [
            [5.0, 0.8, 0.2, 0.1, -0.3, 0.0],
            [0.8, 4.0, -0.5, 0.2, 0.1, 0.4],
            [0.2, -0.5, 3.5, 0.6, -0.2, 0.1],
            [0.1, 0.2, 0.6, 6.0, 0.3, -0.5],
            [-0.3, 0.1, -0.2, 0.3, 2.5, 0.2],
            [0.0, 0.4, 0.1, -0.5, 0.2, 3.0],
        ];
        let inv = invert_6x6(&m);
        for i in 0..6 {
            for j in 0..6 {
                let mut s = 0.0;
                for k in 0..6 {
                    s += m[i][k] * inv[k][j];
                }
                let expected = if i == j { 1.0 } else { 0.0 };
                assert!((s - expected).abs() < 1e-9);
            }
        }
    }
}
