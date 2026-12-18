//! Random numbers.
//!
//! `PyRandom` is a bit-for-bit copy of Python's `random.Random` (Mersenne Twister MT19937,
//! seeded from an int the way CPython / PyPy do it). It exists so the Rust engine can replay
//! the exact battles the Python engine plays and prove that every AI decision is identical.
//! Production runs may later swap in a faster generator behind the same `Rng` trait.

pub trait Rng {
    /// float in [0, 1), Python `random()`
    fn random(&mut self) -> f64;
    /// int in [0, n), Python `_randbelow(n)` (n >= 1)
    fn below(&mut self, n: usize) -> usize;

    /// Python `uniform(a, b)`
    #[inline]
    fn uniform(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.random()
    }
    /// Python `sample(population, k)` for a small population (n <= 21, the pool method),
    /// returning the chosen items in Python's order.
    fn sample_small(&mut self, pop: &[usize], k: usize) -> Vec<usize> {
        let n = pop.len();
        debug_assert!(n <= 21 && k <= 5);
        let mut pool: Vec<usize> = pop.to_vec();
        let mut out = Vec::with_capacity(k);
        for i in 0..k {
            let j = self.below(n - i);
            out.push(pool[j]);
            pool[j] = pool[n - i - 1];
        }
        out
    }
}

const N: usize = 624;
const M: usize = 397;

pub struct PyRandom {
    mt: [u32; N],
    idx: usize,
}

impl PyRandom {
    fn init_genrand(s: u32) -> Self {
        let mut mt = [0u32; N];
        mt[0] = s;
        for i in 1..N {
            mt[i] = 1812433253u32
                .wrapping_mul(mt[i - 1] ^ (mt[i - 1] >> 30))
                .wrapping_add(i as u32);
        }
        PyRandom { mt, idx: N }
    }

    /// `random.Random(seed)` for a non-negative int seed (CPython init_by_array).
    pub fn new(seed: u64) -> Self {
        let mut key: Vec<u32> = Vec::new();
        let mut s = seed;
        while s > 0 {
            key.push(s as u32);
            s >>= 32;
        }
        if key.is_empty() {
            key.push(0);
        }
        let mut r = Self::init_genrand(19650218);
        let mt = &mut r.mt;
        let (mut i, mut j) = (1usize, 0usize);
        let mut k = N.max(key.len());
        while k > 0 {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1664525))
                .wrapping_add(key[j])
                .wrapping_add(j as u32);
            i += 1;
            j += 1;
            if i >= N {
                mt[0] = mt[N - 1];
                i = 1;
            }
            if j >= key.len() {
                j = 0;
            }
            k -= 1;
        }
        k = N - 1;
        while k > 0 {
            mt[i] = (mt[i] ^ (mt[i - 1] ^ (mt[i - 1] >> 30)).wrapping_mul(1566083941))
                .wrapping_sub(i as u32);
            i += 1;
            if i >= N {
                mt[0] = mt[N - 1];
                i = 1;
            }
            k -= 1;
        }
        mt[0] = 0x8000_0000;
        r
    }

    #[inline]
    fn next_u32(&mut self) -> u32 {
        if self.idx >= N {
            self.twist();
        }
        let mut y = self.mt[self.idx];
        self.idx += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y
    }

    fn twist(&mut self) {
        const UPPER: u32 = 0x8000_0000;
        const LOWER: u32 = 0x7fff_ffff;
        const MATRIX_A: u32 = 0x9908_b0df;
        let mt = &mut self.mt;
        for kk in 0..N {
            let y = (mt[kk] & UPPER) | (mt[(kk + 1) % N] & LOWER);
            let mag = if y & 1 != 0 { MATRIX_A } else { 0 };
            mt[kk] = mt[(kk + M) % N] ^ (y >> 1) ^ mag;
        }
        self.idx = 0;
    }

    /// Python `getrandbits(k)` for 1 <= k <= 32
    #[inline]
    fn getrandbits(&mut self, k: u32) -> u32 {
        self.next_u32() >> (32 - k)
    }

    /// Python `randrange(n)` for big n (up to 2^63)
    pub fn randbelow_u64(&mut self, n: u64) -> u64 {
        let k = 64 - n.leading_zeros();
        loop {
            // getrandbits(k) for k > 32: 32-bit words, least significant first, last one shifted
            let mut r: u64 = 0;
            let mut bits = k;
            let mut shift = 0;
            while bits > 0 {
                let w = self.next_u32();
                let take = bits.min(32);
                let w = if take < 32 { w >> (32 - take) } else { w };
                r |= (w as u64) << shift;
                shift += 32;
                bits -= take;
            }
            if r < n {
                return r;
            }
        }
    }

    /// Python `sample(population, k)` for any population size (CPython 3.11 algorithm).
    pub fn sample_any<T: Clone>(&mut self, pop: &[T], k: usize) -> Vec<T> {
        let n = pop.len();
        let mut setsize = 21usize;
        if k > 5 {
            let e = ((k as f64 * 3.0).ln() / 4f64.ln()).ceil() as u32;
            setsize += 4usize.pow(e);
        }
        let mut out = Vec::with_capacity(k);
        if n <= setsize {
            let mut pool: Vec<T> = pop.to_vec();
            for i in 0..k {
                let j = self.below(n - i);
                out.push(pool[j].clone());
                pool[j] = pool[n - i - 1].clone();
            }
        } else {
            let mut sel = std::collections::HashSet::new();
            for _ in 0..k {
                let mut j = self.below(n);
                while sel.contains(&j) {
                    j = self.below(n);
                }
                sel.insert(j);
                out.push(pop[j].clone());
            }
        }
        out
    }
}

impl Rng for PyRandom {
    #[inline]
    fn random(&mut self) -> f64 {
        let a = (self.next_u32() >> 5) as f64;
        let b = (self.next_u32() >> 6) as f64;
        (a * 67108864.0 + b) * (1.0 / 9007199254740992.0)
    }

    #[inline]
    fn below(&mut self, n: usize) -> usize {
        let k = usize::BITS - n.leading_zeros();
        if k > 32 {
            return self.randbelow_u64(n as u64) as usize;
        }
        loop {
            let r = self.getrandbits(k) as usize;
            if r < n {
                return r;
            }
        }
    }
}
