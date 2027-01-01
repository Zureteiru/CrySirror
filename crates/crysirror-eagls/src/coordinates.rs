// SPDX-License-Identifier: MPL-2.0
//! Event coordinate queries at 410bc0, 410d70 and 410de0 (2014).
//! These return integer registers without drawing any primitives.

pub(crate) fn line([x, y, u, v, step]: [i32; 5]) -> [i32; 3] {
    let dx = i64::from(u) - i64::from(x);
    let dy = i64::from(v) - i64::from(y);
    let n = dx.abs().max(dy.abs());
    if step == 0 {
        return [x, y, 1];
    }
    if step < 0 || i64::from(step) > n {
        return [-1, -1, 0];
    }
    // Native integer walk starts with half the major distance, advancing
    // the minor coordinate only on strict underflow. Compute it in O(1).
    let offset = |distance: i64| {
        let count = (distance.abs() * i64::from(step) + (n - 1) / 2) / n;
        count * distance.signum()
    };
    [
        (i64::from(x) + offset(dx)) as i32,
        (i64::from(y) + offset(dy)) as i32,
        1,
    ]
}
pub(crate) fn curve(points: &[i32]) -> [i32; 2] {
    let cubic = points.len() == 9;
    // The cubic handler uses signed division before loading the x87
    // argument. The quadratic handler divides in floating point.
    let t = if cubic {
        f64::from(points[8] / 10000)
    } else {
        f64::from(points[6]) / 10000.0
    };
    let u = 1. - t;
    [0, 1].map(|axis| {
        let p = |i: usize| f64::from(points[2 * i + axis]);
        let v = if cubic {
            u * u * u * p(0) + 3. * u * u * t * p(1) + 3. * u * t * t * p(2) + t * t * t * p(3)
        } else {
            u * u * p(0) + 2. * t * u * p(1) + t * t * p(2)
        };
        if v.trunc() > f64::from(i32::MAX) {
            i32::MIN
        } else {
            v as i32
        }
    })
}
