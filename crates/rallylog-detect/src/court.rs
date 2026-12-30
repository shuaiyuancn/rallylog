use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Size of one half of a court in metres, to the outer lines.
const HALF_WIDTH_M: f64 = 6.1;
const HALF_LENGTH_M: f64 = 6.7;

/// The near half of the court in the picture. Every corner is `[x, y]` as a
/// share of the picture's width and height, counted from the top left.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Court {
    pub near_left: [f64; 2],
    pub near_right: [f64; 2],
    pub net_right: [f64; 2],
    pub net_left: [f64; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("the corners do not outline the near half of a court")]
pub struct InvalidCourt;

impl Court {
    /// Checks that the corners are inside the picture, in the right places, and
    /// form a shape without dents.
    pub fn check(&self) -> Result<(), InvalidCourt> {
        let corners = self.corners();
        let inside = corners
            .iter()
            .flatten()
            .all(|value| (0.0..=1.0).contains(value));
        // Every turn along the outline has to go the same way.
        let round = (0..4).all(|i| {
            let [a, b, c] = [corners[i], corners[(i + 1) % 4], corners[(i + 2) % 4]];
            (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]) < -1e-4
        });
        let net_is_far =
            self.net_left[1] < self.near_left[1] && self.net_right[1] < self.near_right[1];
        if inside && round && net_is_far {
            Ok(())
        } else {
            Err(InvalidCourt)
        }
    }

    const fn corners(&self) -> [[f64; 2]; 4] {
        [
            self.near_left,
            self.near_right,
            self.net_right,
            self.net_left,
        ]
    }

    /// Maps a place in the picture to metres: from the left sideline, and from
    /// the baseline towards the net.
    pub(crate) fn metres(&self) -> Homography {
        let metres = [
            [0.0, 0.0],
            [HALF_WIDTH_M, 0.0],
            [HALF_WIDTH_M, HALF_LENGTH_M],
            [0.0, HALF_LENGTH_M],
        ];
        // Two equations for each corner, with the result in the last column.
        let mut rows = [[0.0; 9]; 8];
        for (i, ([x, y], [u, v])) in self.corners().into_iter().zip(metres).enumerate() {
            rows[2 * i] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
            rows[2 * i + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
        }
        Homography(solve(rows))
    }
}

pub(crate) struct Homography([f64; 8]);

impl Homography {
    pub(crate) fn map(&self, x: f64, y: f64) -> [f64; 2] {
        let h = &self.0;
        let scale = h[6] * x + h[7] * y + 1.0;
        [
            (h[0] * x + h[1] * y + h[2]) / scale,
            (h[3] * x + h[4] * y + h[5]) / scale,
        ]
    }
}

/// Gauss-Jordan elimination, taking the largest pivot each time.
fn solve(mut rows: [[f64; 9]; 8]) -> [f64; 8] {
    for column in 0..8 {
        let pivot = (column..8)
            .max_by(|&a, &b| rows[a][column].abs().total_cmp(&rows[b][column].abs()))
            .unwrap_or(column);
        rows.swap(column, pivot);
        let lead = rows[column][column];
        rows[column] = rows[column].map(|value| value / lead);
        let pivot_row = rows[column];
        for (i, row) in rows.iter_mut().enumerate() {
            if i != column {
                let factor = row[column];
                for (value, lead) in row.iter_mut().zip(pivot_row) {
                    *value -= factor * lead;
                }
            }
        }
    }
    rows.map(|row| row[8])
}

#[cfg(test)]
pub(crate) const EXAMPLE: Court = Court {
    near_left: [0.09, 0.95],
    near_right: [0.92, 0.97],
    net_right: [0.65, 0.69],
    net_left: [0.35, 0.69],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corners_map_to_the_half_court() {
        let map = EXAMPLE.metres();
        for (corner, metres) in
            EXAMPLE
                .corners()
                .into_iter()
                .zip([[0.0, 0.0], [6.1, 0.0], [6.1, 6.7], [0.0, 6.7]])
        {
            let [x, y] = map.map(corner[0], corner[1]);
            assert!((x - metres[0]).abs() < 1e-6 && (y - metres[1]).abs() < 1e-6);
        }
        // Perspective: halfway up the picture is well past halfway to the net.
        let [x, y] = map.map(0.5, 0.82);
        assert!((2.5..3.6).contains(&x));
        assert!(y < 3.35, "the near part looks larger, got {y}");
    }

    #[test]
    fn only_a_near_half_is_accepted() {
        assert_eq!(EXAMPLE.check(), Ok(()));
        let crossed = Court {
            net_left: EXAMPLE.net_right,
            net_right: EXAMPLE.net_left,
            ..EXAMPLE
        };
        assert_eq!(crossed.check(), Err(InvalidCourt));
        let outside = Court {
            near_left: [-0.1, 0.95],
            ..EXAMPLE
        };
        assert_eq!(outside.check(), Err(InvalidCourt));
        let not_a_number = Court {
            near_left: [f64::NAN, 0.95],
            ..EXAMPLE
        };
        assert_eq!(not_a_number.check(), Err(InvalidCourt));
        let flat = Court {
            near_left: EXAMPLE.net_left,
            ..EXAMPLE
        };
        assert_eq!(flat.check(), Err(InvalidCourt));
    }
}
