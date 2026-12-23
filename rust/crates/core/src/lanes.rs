//! Rows of 16-bit whole numbers, sixteen or eight at a time. avx2_too! leaves vectors to the compiler, which does well with floats and bytes but turns a chain of
//! rounding multiplies back into 32 bits at a quarter of the speed, so work that is made of those says here what it wants.

/// A few i16s worked on together. Loads and stores take what a slice has, so a row's end needs no care. Sums hold at the limits of 16 bits.
pub trait Lanes: Copy {
    const N: usize;
    fn all(v: i16) -> Self;
    fn load(from: &[i16]) -> Self;
    fn load_bytes(from: &[u8]) -> Self;
    fn store(self, to: &mut [i16]);
    /// Held to 0..255.
    fn store_bytes(self, to: &mut [u8]);
    fn plus(self, other: Self) -> Self;
    fn less(self, other: Self) -> Self;
    /// self times other / 32768, rounded.
    fn times(self, other: Self) -> Self;
    /// The low 16 bits of the product.
    fn times_whole(self, other: Self) -> Self;
    fn least(self, other: Self) -> Self;
    fn most(self, other: Self) -> Self;
    fn size(self) -> Self;
    fn up<const BY: i32>(self) -> Self;
    fn down<const BY: i32>(self) -> Self;

    /// 2 N bytes worked on together.
    type Bytes: Copy;
    fn bytes(from: &[u8]) -> Self::Bytes;
    /// What `table` has for how far a is from b, / 2^by, its last value from 15 on.
    fn look_up(a: Self::Bytes, b: Self::Bytes, by: i32, table: &[u8; 16]) -> Self::Bytes;
    /// Adds a times (b - here) and c times (d - here) to `sum`, and a and c to `total`: two lots of N in an order of their own, which `in_order` puts right. a and c go up to 127, and are 0 where the difference doesn't fit i8.
    fn add_two(here: Self::Bytes, two: [(Self::Bytes, Self::Bytes); 2], sum: &mut [Self; 2], total: &mut [Self; 2]);
    fn in_order(two: [Self; 2]) -> [Self; 2];

    #[inline(always)]
    fn held(self, low: i16, high: i16) -> Self {
        self.most(Self::all(low)).least(Self::all(high))
    }
}

/// The first N of a slice, with zeros where it has fewer.
#[inline(always)]
fn first<T: Copy + Default, const N: usize>(from: &[T]) -> [T; N] {
    match from.first_chunk::<N>() {
        Some(all) => *all,
        None => {
            let mut some = [T::default(); N];
            some[..from.len()].copy_from_slice(from);
            some
        }
    }
}

#[inline(always)]
fn put<T: Copy, const N: usize>(all: [T; N], to: &mut [T]) {
    match to.first_chunk_mut::<N>() {
        Some(to) => *to = all,
        None => to.copy_from_slice(&all[..to.len()]),
    }
}

/// Without instructions to count on.
#[derive(Clone, Copy)]
pub struct Plain([i16; 8]);

impl Plain {
    #[inline(always)]
    fn with(self, other: Self, f: impl Fn(i16, i16) -> i16) -> Self {
        Plain(std::array::from_fn(|i| f(self.0[i], other.0[i])))
    }
}

impl Lanes for Plain {
    const N: usize = 8;
    #[inline(always)]
    fn all(v: i16) -> Self {
        Plain([v; 8])
    }
    #[inline(always)]
    fn load(from: &[i16]) -> Self {
        Plain(first(from))
    }
    #[inline(always)]
    fn load_bytes(from: &[u8]) -> Self {
        Plain(first::<u8, 8>(from).map(i16::from))
    }
    #[inline(always)]
    fn store(self, to: &mut [i16]) {
        put(self.0, to);
    }
    #[inline(always)]
    fn store_bytes(self, to: &mut [u8]) {
        put(self.0.map(|v| v.clamp(0, 255) as u8), to);
    }
    #[inline(always)]
    fn plus(self, other: Self) -> Self {
        self.with(other, i16::saturating_add)
    }
    #[inline(always)]
    fn less(self, other: Self) -> Self {
        self.with(other, i16::saturating_sub)
    }
    #[inline(always)]
    fn times(self, other: Self) -> Self {
        self.with(other, |a, b| ((a as i32 * b as i32 + (1 << 14)) >> 15) as i16)
    }
    #[inline(always)]
    fn times_whole(self, other: Self) -> Self {
        self.with(other, i16::wrapping_mul)
    }
    #[inline(always)]
    fn least(self, other: Self) -> Self {
        self.with(other, i16::min)
    }
    #[inline(always)]
    fn most(self, other: Self) -> Self {
        self.with(other, i16::max)
    }
    #[inline(always)]
    fn size(self) -> Self {
        Plain(self.0.map(i16::wrapping_abs))
    }
    #[inline(always)]
    fn up<const BY: i32>(self) -> Self {
        Plain(self.0.map(|v| v << BY))
    }
    #[inline(always)]
    fn down<const BY: i32>(self) -> Self {
        Plain(self.0.map(|v| v >> BY))
    }

    type Bytes = [u8; 16];
    #[inline(always)]
    fn bytes(from: &[u8]) -> [u8; 16] {
        first(from)
    }
    #[inline(always)]
    fn look_up(a: [u8; 16], b: [u8; 16], by: i32, table: &[u8; 16]) -> [u8; 16] {
        std::array::from_fn(|i| table[(a[i].abs_diff(b[i]) >> by).min(15) as usize])
    }
    #[inline(always)]
    fn add_two(here: [u8; 16], two: [([u8; 16], [u8; 16]); 2], sum: &mut [Self; 2], total: &mut [Self; 2]) {
        for (w, v) in two {
            for i in 0..16 {
                sum[i / 8].0[i % 8] += w[i] as i16 * v[i].wrapping_sub(here[i]) as i8 as i16;
                total[i / 8].0[i % 8] += w[i] as i16;
            }
        }
    }
    #[inline(always)]
    fn in_order(two: [Self; 2]) -> [Self; 2] {
        two
    }
}

#[cfg(target_arch = "x86_64")]
pub use x86::{Narrow, Wide};

#[cfg(target_arch = "x86_64")]
mod x86 {
    use super::{first, put, Lanes};
    use std::arch::x86_64::*;

    /// AVX2 interleaves within each half of a vector, so the middle two quarters change places.
    macro_rules! halves_swapped {
        ($a:ident, $b:ident) => {
            unsafe { [_mm256_permute2x128_si256::<0x20>($a, $b), _mm256_permute2x128_si256::<0x31>($a, $b)] }
        };
    }
    macro_rules! as_they_are {
        ($a:ident, $b:ident) => {
            [$a, $b]
        };
    }

    /// One kind of vector as Lanes, from the names its instructions have.
    macro_rules! lanes {
        ($(#[$doc:meta])* $name:ident, $all:ty, $n:literal, $set:ident, $bytes:ident, $adds:ident, $subs:ident, $mulhrs:ident, $mullo:ident, $min:ident, $max:ident, $abs:ident, $slli:ident, $srai:ident, $pack:expr, $table:expr, $subs8:ident, $or:ident, $srl:ident, $and:ident, $set8:ident, $min8:ident, $shuffle:ident, $sub8:ident, $low:ident, $high:ident, $madd:ident, $in_order:ident) => {
            $(#[$doc])*
            #[derive(Clone, Copy)]
            pub struct $name($all);

            // SAFETY, for every block here: lanes_too! is the only thing that uses these, in a function built for the instructions after asking whether the processor
            // has them, and the casts are between vectors and arrays of the same size, which take any bits
            #[allow(clippy::undocumented_unsafe_blocks)]
            impl Lanes for $name {
                const N: usize = $n;
                #[inline(always)]
                fn all(v: i16) -> Self {
                    $name(unsafe { $set(v) })
                }
                #[inline(always)]
                fn load(from: &[i16]) -> Self {
                    $name(unsafe { std::mem::transmute::<[i16; $n], $all>(first(from)) })
                }
                #[inline(always)]
                fn load_bytes(from: &[u8]) -> Self {
                    let mut low = [0u8; 16];
                    low[..$n].copy_from_slice(&first::<u8, $n>(from));
                    $name(unsafe { $bytes(std::mem::transmute::<[u8; 16], __m128i>(low)) })
                }
                #[inline(always)]
                fn store(self, to: &mut [i16]) {
                    put(unsafe { std::mem::transmute::<$all, [i16; $n]>(self.0) }, to);
                }
                #[inline(always)]
                fn store_bytes(self, to: &mut [u8]) {
                    let low: [u8; 16] = unsafe { std::mem::transmute::<__m128i, [u8; 16]>($pack(self.0)) };
                    put(first::<u8, $n>(&low), to);
                }
                #[inline(always)]
                fn plus(self, other: Self) -> Self {
                    $name(unsafe { $adds(self.0, other.0) })
                }
                #[inline(always)]
                fn less(self, other: Self) -> Self {
                    $name(unsafe { $subs(self.0, other.0) })
                }
                #[inline(always)]
                fn times(self, other: Self) -> Self {
                    $name(unsafe { $mulhrs(self.0, other.0) })
                }
                #[inline(always)]
                fn times_whole(self, other: Self) -> Self {
                    $name(unsafe { $mullo(self.0, other.0) })
                }
                #[inline(always)]
                fn least(self, other: Self) -> Self {
                    $name(unsafe { $min(self.0, other.0) })
                }
                #[inline(always)]
                fn most(self, other: Self) -> Self {
                    $name(unsafe { $max(self.0, other.0) })
                }
                #[inline(always)]
                fn size(self) -> Self {
                    $name(unsafe { $abs(self.0) })
                }
                #[inline(always)]
                fn up<const BY: i32>(self) -> Self {
                    $name(unsafe { $slli::<BY>(self.0) })
                }
                #[inline(always)]
                fn down<const BY: i32>(self) -> Self {
                    $name(unsafe { $srai::<BY>(self.0) })
                }

                type Bytes = $all;
                #[inline(always)]
                fn bytes(from: &[u8]) -> $all {
                    unsafe { std::mem::transmute::<[u8; 2 * $n], $all>(first(from)) }
                }
                #[inline(always)]
                fn look_up(a: $all, b: $all, by: i32, table: &[u8; 16]) -> $all {
                    unsafe {
                        let far = $or($subs8(a, b), $subs8(b, a));
                        let far = $and($srl(far, _mm_cvtsi32_si128(by)), $set8((0xffu8 >> by) as i8));
                        $shuffle($table(std::mem::transmute::<[u8; 16], __m128i>(*table)), $min8(far, $set8(15)))
                    }
                }
                #[inline(always)]
                fn add_two(here: $all, [(a, b), (c, d)]: [($all, $all); 2], sum: &mut [Self; 2], total: &mut [Self; 2]) {
                    unsafe {
                        let (b, d, one) = ($sub8(b, here), $sub8(d, here), $set8(1));
                        for (i, (w, v)) in [($low(a, c), $low(b, d)), ($high(a, c), $high(b, d))].into_iter().enumerate() {
                            sum[i] = sum[i].plus($name($madd(w, v)));
                            total[i] = total[i].plus($name($madd(w, one)));
                        }
                    }
                }
                #[inline(always)]
                fn in_order(two: [Self; 2]) -> [Self; 2] {
                    let [a, b] = two.map(|v| v.0);
                    let [a, b] = $in_order!(a, b);
                    [$name(a), $name(b)]
                }
            }
        };
    }

    lanes!(
        /// With AVX2.
        Wide, __m256i, 16, _mm256_set1_epi16, _mm256_cvtepu8_epi16, _mm256_adds_epi16, _mm256_subs_epi16, _mm256_mulhrs_epi16, _mm256_mullo_epi16, _mm256_min_epi16, _mm256_max_epi16, _mm256_abs_epi16,
        _mm256_slli_epi16, _mm256_srai_epi16, |v| _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v)),
        |t| _mm256_broadcastsi128_si256(t), _mm256_subs_epu8, _mm256_or_si256, _mm256_srl_epi16, _mm256_and_si256, _mm256_set1_epi8, _mm256_min_epu8, _mm256_shuffle_epi8, _mm256_sub_epi8,
        _mm256_unpacklo_epi8, _mm256_unpackhi_epi8, _mm256_maddubs_epi16, halves_swapped
    );
    lanes!(
        /// With SSE4.1.
        Narrow, __m128i, 8, _mm_set1_epi16, _mm_cvtepu8_epi16, _mm_adds_epi16, _mm_subs_epi16, _mm_mulhrs_epi16, _mm_mullo_epi16, _mm_min_epi16, _mm_max_epi16, _mm_abs_epi16,
        _mm_slli_epi16, _mm_srai_epi16, |v| _mm_packus_epi16(v, v),
        |t| t, _mm_subs_epu8, _mm_or_si128, _mm_srl_epi16, _mm_and_si128, _mm_set1_epi8, _mm_min_epu8, _mm_shuffle_epi8, _mm_sub_epi8,
        _mm_unpacklo_epi8, _mm_unpackhi_epi8, _mm_maddubs_epi16, as_they_are
    );
}

/// A function over rows written once for any Lanes, built for AVX2, for SSE4.1 and without either, and picked by what the processor has.
#[macro_export]
macro_rules! lanes_too {
    ($(#[$doc:meta])* $vis:vis fn $name:ident<$lanes:ident>($($arg:ident: $ty:ty),* $(,)?) $body:block) => {
        $(#[$doc])*
        $vis fn $name($($arg: $ty),*) {
            #[inline(always)]
            fn any<$lanes: $crate::lanes::Lanes>($($arg: $ty),*) $body
            #[cfg(target_arch = "x86_64")]
            #[target_feature(enable = "avx2")]
            fn wide($($arg: $ty),*) {
                any::<$crate::lanes::Wide>($($arg),*)
            }
            #[cfg(target_arch = "x86_64")]
            #[target_feature(enable = "sse4.1")]
            fn mid($($arg: $ty),*) {
                any::<$crate::lanes::Narrow>($($arg),*)
            }
            #[cfg(target_arch = "x86_64")]
            if $crate::image::avx2_wanted() {
                // SAFETY: the processor was just asked whether it has AVX2
                return unsafe { wide($($arg),*) };
            }
            #[cfg(target_arch = "x86_64")]
            if $crate::image::sse41_wanted() {
                // SAFETY: the processor was just asked whether it has SSE4.1
                return unsafe { mid($($arg),*) };
            }
            any::<$crate::lanes::Plain>($($arg),*)
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::lanes_too! {
        /// Every operation on a row, so each kind of vector has to give the same.
        fn all_of_them<L>(a: &[i16], b: &[i16], bytes: &[u8], out: &mut [i16], out_bytes: &mut [u8]) {
            let n = a.len();
            for x in (0..n).step_by(L::N) {
                let (p, q) = (L::load(&a[x..n]), L::load(&b[x..n]));
                let mixed = p.plus(q).times(q.less(p)).most(p.times_whole(q).down::<3>()).least(q.size().up::<1>());
                mixed.held(-20_000, 20_000).plus(L::load_bytes(&bytes[x..n])).store(&mut out[x..n]);
                p.down::<5>().store_bytes(&mut out_bytes[x..n]);
            }
        }
    }

    crate::lanes_too! {
        fn weighed<L>(here: &[u8], two: [&[u8]; 2], by: i32, table: &[u8; 16], sum: &mut [i16], total: &mut [i16]) {
            let n = here.len();
            for x in (0..n).step_by(2 * L::N) {
                let (centre, a, b) = (L::bytes(&here[x..n]), L::bytes(&two[0][x..n]), L::bytes(&two[1][x..n]));
                let (mut s, mut t) = ([L::all(0); 2], [L::all(0); 2]);
                L::add_two(centre, [(L::look_up(a, centre, by, table), a), (L::look_up(b, centre, by, table), b)], &mut s, &mut t);
                let half = (x + L::N).min(n);
                let ([s, s2], [t, t2]) = (L::in_order(s), L::in_order(t));
                s.store(&mut sum[x..n]);
                s2.store(&mut sum[half..n]);
                t.store(&mut total[x..n]);
                t2.store(&mut total[half..n]);
            }
        }
    }

    fn noise(n: usize, mut x: u32) -> Vec<u8> {
        (0..n).map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        }).collect()
    }

    #[test]
    fn every_kind_of_vector_gives_the_same_at_any_length() {
        let wide = |seed: u32, n: usize| noise(2 * n, seed).as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes(*b)).collect::<Vec<i16>>();
        let table: [u8; 16] = std::array::from_fn(|i| 120 - 8 * i as u8);
        for n in [1usize, 7, 8, 9, 15, 16, 17, 31, 32, 33, 47, 64, 1921] {
            let (a, b, bytes, near, far) = (wide(3, n), wide(5, n), noise(n, 7), noise(n, 9), noise(n, 11));
            let run = || {
                let (mut out, mut out_bytes, mut sum, mut total) = (vec![0i16; n], vec![0u8; n], vec![0i16; n], vec![0i16; n]);
                all_of_them(&a, &b, &bytes, &mut out, &mut out_bytes);
                // Its last value is 0, so differences that don't fit a byte with a sign count for nothing
                let table = std::array::from_fn(|i| if i == 15 { 0 } else { table[i] });
                weighed(&bytes, [&near, &far], 2, &table, &mut sum, &mut total);
                (out, out_bytes, sum, total)
            };
            let plain = crate::image::scalar_switch::plain(run);
            assert!(run() == plain, "{n}");
            assert!(plain.1.iter().zip(&a).all(|(o, a)| *o == (a >> 5).clamp(0, 255) as u8));
        }
    }

    #[test]
    fn times_is_a_rounded_product_of_fractions() {
        assert_eq!(Plain::all(16384).times(Plain::all(16384)).0, [8192; 8]);
        assert_eq!(Plain::all(-3).times(Plain::all(16384)).0, [-1; 8]);
    }
}
