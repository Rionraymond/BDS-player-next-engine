use wide::f64x4;

pub(crate) fn dot_product_strided_ordered(
    coefficients: &[f64],
    coefficient_start: usize,
    coefficient_step: usize,
    samples: &[i8],
    sample_start: usize,
    sample_step: usize,
    count: usize,
) -> f64 {
    debug_assert!(coefficient_step > 0 && sample_step > 0);
    debug_assert!(count == 0 || coefficient_start >= (count - 1) * coefficient_step);
    debug_assert!(count == 0 || sample_start + (count - 1) * sample_step < samples.len());
    let mut sum = 0.0;
    let vector_count = count / 4 * 4;
    for offset in (0..vector_count).step_by(4) {
        let coefficient = f64x4::from([
            coefficients[coefficient_start - offset * coefficient_step],
            coefficients[coefficient_start - (offset + 1) * coefficient_step],
            coefficients[coefficient_start - (offset + 2) * coefficient_step],
            coefficients[coefficient_start - (offset + 3) * coefficient_step],
        ]);
        let sample = f64x4::from([
            samples[sample_start + offset * sample_step] as f64,
            samples[sample_start + (offset + 1) * sample_step] as f64,
            samples[sample_start + (offset + 2) * sample_step] as f64,
            samples[sample_start + (offset + 3) * sample_step] as f64,
        ]);
        let products: [f64; 4] = (coefficient * sample).into();
        sum += products[0];
        sum += products[1];
        sum += products[2];
        sum += products[3];
    }
    for offset in vector_count..count {
        sum += coefficients[coefficient_start - offset * coefficient_step]
            * samples[sample_start + offset * sample_step] as f64;
    }
    sum
}

pub(crate) fn dot_product_ordered(left: &[f64], right: &[f64]) -> f64 {
    debug_assert_eq!(left.len(), right.len());
    let vector_len = left.len() / 4 * 4;
    let mut sum = 0.0;
    for index in (0..vector_len).step_by(4) {
        let a = f64x4::from([
            left[index], left[index + 1], left[index + 2], left[index + 3],
        ]);
        let b = f64x4::from([
            right[index], right[index + 1], right[index + 2], right[index + 3],
        ]);
        let products: [f64; 4] = (a * b).into();
        // Preserve the scalar encoder's exact left-to-right accumulation order.
        sum += products[0];
        sum += products[1];
        sum += products[2];
        sum += products[3];
    }
    for index in vector_len..left.len() {
        sum += left[index] * right[index];
    }
    sum
}

pub(crate) fn dot_product(left: &[f64], right: &[f64]) -> f64 {
    debug_assert_eq!(left.len(), right.len());
    let vector_len = left.len() / 4 * 4;
    let mut accumulator = f64x4::splat(0.0);
    for index in (0..vector_len).step_by(4) {
        let a = f64x4::from([
            left[index], left[index + 1], left[index + 2], left[index + 3],
        ]);
        let b = f64x4::from([
            right[index], right[index + 1], right[index + 2], right[index + 3],
        ]);
        accumulator += a * b;
    }
    let lanes: [f64; 4] = accumulator.into();
    let mut sum = ((lanes[0] + lanes[1]) + lanes[2]) + lanes[3];
    for index in vector_len..left.len() {
        sum += left[index] * right[index];
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::dot_product;

    fn scalar_dot(left: &[f64], right: &[f64]) -> f64 {
        left.iter().zip(right).map(|(a, b)| a * b).sum()
    }

    #[test]
    fn strided_vector_dot_is_bit_exact_to_scalar_accumulation() {
        let coefficients: Vec<f64> = (0..2048)
            .map(|index| ((index * 29 % 127) as f64 - 63.0) / 71.0)
            .collect();
        let samples: Vec<i8> = (0..512)
            .map(|index| if index % 3 == 0 { -1 } else { 1 })
            .collect();
        for count in [1usize, 2, 3, 4, 5, 31, 64, 101, 102, 103] {
            let coefficient_start = (count - 1) * 10 + 7;
            let sample_start = 11;
            let mut expected = 0.0;
            for offset in 0..count {
                expected += coefficients[coefficient_start - offset * 10]
                    * samples[sample_start + offset] as f64;
            }
            let actual = super::dot_product_strided_ordered(
                &coefficients, coefficient_start, 10, &samples, sample_start, 1, count,
            );
            assert_eq!(actual.to_bits(), expected.to_bits(), "count={count}");
        }
    }

    #[test]
    fn ordered_vector_dot_is_bit_exact_to_scalar_accumulation() {
        for length in [1usize, 2, 3, 4, 5, 31, 64, 101, 102, 103, 1728, 3264, 6529] {
            let left: Vec<f64> = (0..length)
                .map(|index| ((index * 37 % 101) as f64 - 50.0) / 53.0)
                .collect();
            let right: Vec<f64> = (0..length)
                .map(|index| ((index * 19 % 97) as f64 - 48.0) / 61.0)
                .collect();
            let mut expected = 0.0;
            for (&a, &b) in left.iter().zip(&right) {
                expected += a * b;
            }
            assert_eq!(super::dot_product_ordered(&left, &right).to_bits(), expected.to_bits());
        }
    }

    #[test]
    fn vector_dot_matches_scalar_reference_for_fir_lengths() {
        for length in [1usize, 2, 3, 4, 5, 31, 64, 101, 102, 103, 1728, 3264, 6529] {
            let left: Vec<f64> = (0..length)
                .map(|index| ((index * 37 % 101) as f64 - 50.0) / 53.0)
                .collect();
            let right: Vec<f64> = (0..length)
                .map(|index| ((index * 19 % 97) as f64 - 48.0) / 61.0)
                .collect();
            let expected = scalar_dot(&left, &right);
            let actual = dot_product(&left, &right);
            assert!((actual - expected).abs() <= 2e-12 * expected.abs().max(1.0),
                "length={length}, actual={actual:e}, expected={expected:e}");
        }
    }
}
