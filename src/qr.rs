//! Pure-Rust ISO/IEC 18004 QR code encoder (byte mode, error correction levels L and M,
//! versions 1 to 40) for rendering scannable `sw://pair?...` pairing links directly in
//! Somewhere Desktop without adding external dependencies.

use rune::Pixels;

/// Standard quiet-zone margin (ISO/IEC 18004 requires at least 4 light modules on each side).
pub(crate) const QUIET_MODULES: usize = 4;

/// Error correction level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QrLevel {
    /// Recovers ~7% of codewords; produces the smallest symbol for long pairing URIs.
    Low = 0,
    /// Recovers ~15% of codewords.
    #[cfg_attr(not(test), allow(dead_code))]
    Medium = 1,
}

impl QrLevel {
    const fn index(self) -> usize {
        self as usize
    }

    const fn format_bits(self) -> usize {
        match self {
            Self::Low => 1,
            Self::Medium => 0,
        }
    }
}

/// Encoded QR symbol (`size × size` modules, row-major, `true` = dark).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QrCode {
    size: usize,
    version: usize,
    mask: usize,
    modules: Vec<bool>,
}

/// Error-correction codewords per block by `[level][version]` (index 0 unused).
const ECC_PER_BLOCK: [[usize; 41]; 2] = [
    [
        0, 7, 10, 15, 20, 26, 18, 20, 24, 30, 18, 20, 24, 26, 30, 22, 24, 28, 30, 28, 28, 28, 28,
        30, 30, 26, 28, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30, 30,
    ],
    [
        0, 10, 16, 26, 18, 24, 16, 18, 22, 22, 26, 30, 22, 22, 24, 24, 28, 28, 26, 26, 26, 26, 28,
        28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    ],
];

/// Number of Reed-Solomon blocks by `[level][version]` (index 0 unused).
const NUM_BLOCKS: [[usize; 41]; 2] = [
    [
        0, 1, 1, 1, 1, 1, 2, 2, 2, 2, 4, 4, 4, 4, 4, 6, 6, 6, 6, 7, 8, 8, 9, 9, 10, 12, 12, 12, 13,
        14, 15, 16, 17, 18, 19, 19, 20, 21, 22, 24, 25,
    ],
    [
        0, 1, 1, 1, 2, 2, 4, 4, 4, 5, 5, 5, 8, 9, 9, 10, 10, 11, 13, 14, 16, 17, 17, 18, 20, 21,
        23, 25, 26, 28, 29, 31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
    ],
];

const fn raw_data_modules(ver: usize) -> usize {
    let mut result = (16 * ver + 128) * ver + 64;
    if ver >= 2 {
        let num_align = ver / 7 + 2;
        result -= (25 * num_align - 10) * num_align - 55;
        if ver >= 7 {
            result -= 36;
        }
    }
    result
}

const fn data_codewords(ver: usize, level: QrLevel) -> usize {
    let idx = level.index();
    raw_data_modules(ver) / 8 - ECC_PER_BLOCK[idx][ver] * NUM_BLOCKS[idx][ver]
}

impl QrCode {
    /// Encodes `text` in byte mode using the smallest QR version (1..=40) that fits at `level`.
    pub(crate) fn encode(text: &str, level: QrLevel) -> Result<Self, &'static str> {
        let data = text.as_bytes();
        let mut ver = 0usize;
        for v in 1..=40 {
            let count_bits = if v >= 10 { 16 } else { 8 };
            if 4 + count_bits + 8 * data.len() <= data_codewords(v, level) * 8 {
                ver = v;
                break;
            }
        }
        if ver == 0 {
            return Err("text too long for a QR code");
        }
        let codewords = build_data(data, ver, level);
        let mut sym = Symbol::new(ver);
        sym.draw_function_patterns();
        sym.draw_codewords(&add_ecc_and_interleave(&codewords, ver, level));

        let mut best_mask = 0usize;
        let mut best_penalty = usize::MAX;
        for mask in 0..8 {
            sym.apply_mask(mask);
            sym.draw_format_bits(level, mask);
            let penalty = sym.penalty();
            if penalty < best_penalty {
                best_mask = mask;
                best_penalty = penalty;
            }
            sym.apply_mask(mask);
        }
        sym.apply_mask(best_mask);
        sym.draw_format_bits(level, best_mask);

        Ok(Self {
            size: sym.size,
            version: ver,
            mask: best_mask,
            modules: sym.modules,
        })
    }

    #[cfg(test)]
    pub(crate) const fn size(&self) -> usize {
        self.size
    }

    #[cfg(test)]
    pub(crate) const fn version(&self) -> usize {
        self.version
    }

    #[cfg(test)]
    pub(crate) const fn mask(&self) -> usize {
        self.mask
    }

    /// Reports whether the module at `(x, y)` is dark (`false` outside bounds).
    #[must_use]
    pub(crate) fn dark(&self, x: usize, y: usize) -> bool {
        if x >= self.size || y >= self.size {
            return false;
        }
        self.modules[y * self.size + x]
    }

    /// Renders the symbol into an opaque RGBA8 bitmap (1 pixel per module) with a pure-white
    /// `quiet`-module border so dark UI themes never break scanner contrast.
    #[must_use]
    pub(crate) fn to_rgba(&self, quiet: usize) -> Option<(u32, u32, Vec<u8>)> {
        let side = self.size.checked_add(quiet.checked_mul(2)?)?;
        let side_u32 = u32::try_from(side).ok()?;
        let byte_len = side.checked_mul(side)?.checked_mul(4)?;
        let mut rgba = vec![255u8; byte_len];
        for y in 0..self.size {
            for x in 0..self.size {
                if self.dark(x, y) {
                    let px = ((y + quiet) * side + (x + quiet)) * 4;
                    rgba[px] = 0;
                    rgba[px + 1] = 0;
                    rgba[px + 2] = 0;
                    rgba[px + 3] = 255;
                }
            }
        }
        Some((side_u32, side_u32, rgba))
    }

    /// Renders the symbol directly into a GPU-uploadable [`Pixels`] handle plus its side length.
    #[must_use]
    pub(crate) fn to_pixels(&self, quiet: usize) -> Option<(Pixels, u32)> {
        let (w, h, rgba) = self.to_rgba(quiet)?;
        Some((Pixels::from_rgba(w, h, rgba), w))
    }
}

/// Chooses an integer-multiple logical display size for nearest-neighbour QR rendering so every
/// module keeps uniform pixel thickness across all 40 versions inside the pairing modal.
#[must_use]
pub(crate) fn qr_display_px(side: u32) -> f32 {
    if side == 0 {
        return 192.0;
    }
    let mult = (200 / side).max(1);
    side.saturating_mul(mult) as f32
}

fn append_bits(bits: &mut Vec<bool>, val: usize, count: usize) {
    for i in (0..count).rev() {
        bits.push(((val >> i) & 1) != 0);
    }
}

fn build_data(data: &[u8], ver: usize, level: QrLevel) -> Vec<u8> {
    let capacity = data_codewords(ver, level) * 8;
    let mut bits = Vec::with_capacity(capacity);
    append_bits(&mut bits, 0x4, 4);
    let count_bits = if ver >= 10 { 16 } else { 8 };
    append_bits(&mut bits, data.len(), count_bits);
    for &b in data {
        append_bits(&mut bits, usize::from(b), 8);
    }
    let term = 4.min(capacity.saturating_sub(bits.len()));
    append_bits(&mut bits, 0, term);
    let align = (8 - (bits.len() % 8)) % 8;
    append_bits(&mut bits, 0, align);
    let mut pad = 0xECusize;
    while bits.len() < capacity {
        append_bits(&mut bits, pad, 8);
        pad ^= 0xEC ^ 0x11;
    }
    let mut out = vec![0u8; bits.len() / 8];
    for (i, &bit) in bits.iter().enumerate() {
        if bit {
            out[i >> 3] |= 1u8 << (7 - (i & 7));
        }
    }
    out
}

fn gf_mul(x: u8, y: u8) -> u8 {
    let mut z = 0usize;
    for i in (0..8).rev() {
        z = (z << 1) ^ ((z >> 7) * 0x11D);
        z ^= usize::from((y >> i) & 1) * usize::from(x);
    }
    z as u8
}

fn rs_divisor(degree: usize) -> Vec<u8> {
    let mut result = vec![0u8; degree];
    result[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            result[j] = gf_mul(result[j], root);
            if j + 1 < degree {
                result[j] ^= result[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    result
}

fn rs_remainder(data: &[u8], divisor: &[u8]) -> Vec<u8> {
    let mut result = vec![0u8; divisor.len()];
    for &b in data {
        let factor = b ^ result[0];
        result.copy_within(1.., 0);
        if let Some(last) = result.last_mut() {
            *last = 0;
        }
        for (r, &d) in result.iter_mut().zip(divisor.iter()) {
            *r ^= gf_mul(d, factor);
        }
    }
    result
}

fn add_ecc_and_interleave(data: &[u8], ver: usize, level: QrLevel) -> Vec<u8> {
    let idx = level.index();
    let blocks = NUM_BLOCKS[idx][ver];
    let ecc_len = ECC_PER_BLOCK[idx][ver];
    let raw = raw_data_modules(ver) / 8;
    let num_short = blocks - (raw % blocks);
    let short_len = raw / blocks;
    let divisor = rs_divisor(ecc_len);
    let mut all = Vec::with_capacity(blocks);
    let mut k = 0usize;
    for i in 0..blocks {
        let mut n = short_len - ecc_len;
        if i >= num_short {
            n += 1;
        }
        let mut blk = data[k..k + n].to_vec();
        k += n;
        let ecc = rs_remainder(&blk, &divisor);
        if i < num_short {
            blk.push(0);
        }
        blk.extend_from_slice(&ecc);
        all.push(blk);
    }
    let mut out = Vec::with_capacity(raw);
    let col_count = all.first().map_or(0, Vec::len);
    for i in 0..col_count {
        for (j, blk) in all.iter().enumerate() {
            if i != short_len - ecc_len || j >= num_short {
                out.push(blk[i]);
            }
        }
    }
    out
}

struct Symbol {
    ver: usize,
    size: usize,
    modules: Vec<bool>,
    function: Vec<bool>,
}

impl Symbol {
    fn new(ver: usize) -> Self {
        let size = ver * 4 + 17;
        Self {
            ver,
            size,
            modules: vec![false; size * size],
            function: vec![false; size * size],
        }
    }

    fn idx(&self, x: usize, y: usize) -> usize {
        y * self.size + x
    }

    fn set_function(&mut self, x: usize, y: usize, dark: bool) {
        let i = self.idx(x, y);
        self.modules[i] = dark;
        self.function[i] = true;
    }

    fn alignment_positions(&self) -> Vec<usize> {
        if self.ver == 1 {
            return Vec::new();
        }
        let num_align = self.ver / 7 + 2;
        let step = (self.ver * 8 + num_align * 3 + 5) / (num_align * 4 - 4) * 2;
        let mut result = vec![0usize; num_align];
        result[0] = 6;
        let mut pos = self.size - 7;
        for i in (1..num_align).rev() {
            result[i] = pos;
            pos = pos.saturating_sub(step);
        }
        result
    }

    fn draw_function_patterns(&mut self) {
        for i in 0..self.size {
            self.set_function(6, i, i % 2 == 0);
            self.set_function(i, 6, i % 2 == 0);
        }
        let size_i = self.size as isize;
        for [cx, cy] in [[3isize, 3], [size_i - 4, 3], [3, size_i - 4]] {
            for dy in -4isize..=4 {
                for dx in -4isize..=4 {
                    let x = cx + dx;
                    let y = cy + dy;
                    if x >= 0 && x < size_i && y >= 0 && y < size_i {
                        let dist = dx.abs().max(dy.abs());
                        self.set_function(x as usize, y as usize, dist != 2 && dist != 4);
                    }
                }
            }
        }
        let pos = self.alignment_positions();
        let last = pos.len().saturating_sub(1);
        for (i, &px) in pos.iter().enumerate() {
            for (j, &py) in pos.iter().enumerate() {
                if (i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0) {
                    continue;
                }
                for dy in -2isize..=2 {
                    for dx in -2isize..=2 {
                        let x = (px as isize + dx) as usize;
                        let y = (py as isize + dy) as usize;
                        self.set_function(x, y, dx.abs().max(dy.abs()) != 1);
                    }
                }
            }
        }
        self.draw_format_bits(QrLevel::Low, 0);
        if self.ver >= 7 {
            let mut rem = self.ver;
            for _ in 0..12 {
                rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
            }
            let bits = (self.ver << 12) | rem;
            for i in 0..18 {
                let dark = ((bits >> i) & 1) != 0;
                let a = self.size - 11 + (i % 3);
                let b = i / 3;
                self.set_function(a, b, dark);
                self.set_function(b, a, dark);
            }
        }
    }

    fn draw_format_bits(&mut self, level: QrLevel, mask: usize) {
        let data = (level.format_bits() << 3) | mask;
        let mut rem = data;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let bits = ((data << 10) | rem) ^ 0x5412;
        let bit = |i: usize| ((bits >> i) & 1) != 0;
        for i in 0..=5 {
            self.set_function(8, i, bit(i));
        }
        self.set_function(8, 7, bit(6));
        self.set_function(8, 8, bit(7));
        self.set_function(7, 8, bit(8));
        for i in 9..15 {
            self.set_function(14 - i, 8, bit(i));
        }
        for i in 0..8 {
            self.set_function(self.size - 1 - i, 8, bit(i));
        }
        for i in 8..15 {
            self.set_function(8, self.size - 15 + i, bit(i));
        }
        self.set_function(8, self.size - 8, true);
    }

    fn draw_codewords(&mut self, data: &[u8]) {
        let mut i = 0usize;
        let mut right = (self.size as isize) - 1;
        while right >= 1 {
            if right == 6 {
                right = 5;
            }
            for vert in 0..self.size {
                for j in 0..2isize {
                    let x = (right - j) as usize;
                    let upward = ((right + 1) & 2) == 0;
                    let y = if upward { self.size - 1 - vert } else { vert };
                    let idx = self.idx(x, y);
                    if !self.function[idx] && i < data.len() * 8 {
                        self.modules[idx] = ((data[i >> 3] >> (7 - (i & 7))) & 1) != 0;
                        i += 1;
                    }
                }
            }
            right -= 2;
        }
    }

    fn apply_mask(&mut self, mask: usize) {
        for y in 0..self.size {
            for x in 0..self.size {
                let idx = self.idx(x, y);
                if !self.function[idx] && mask_bit(mask, x, y) {
                    self.modules[idx] = !self.modules[idx];
                }
            }
        }
    }

    fn penalty(&self) -> usize {
        let mut score = 0usize;
        let mut line = vec![false; self.size];
        for a in 0..self.size {
            let row_slice = &self.modules[a * self.size..(a + 1) * self.size];
            for b in 0..self.size {
                line[b] = self.modules[b * self.size + a];
            }
            score += 40 * (finder_like(row_slice) + finder_like(&line));
        }
        for pass in 0..2 {
            for a in 0..self.size {
                let mut run = 0usize;
                let mut prev = false;
                for b in 0..self.size {
                    let cur = if pass == 0 {
                        self.modules[a * self.size + b]
                    } else {
                        self.modules[b * self.size + a]
                    };
                    if b > 0 && cur == prev {
                        run += 1;
                        if run == 5 {
                            score += 3;
                        } else if run > 5 {
                            score += 1;
                        }
                    } else {
                        run = 1;
                    }
                    prev = cur;
                }
            }
        }
        let mut dark = 0usize;
        for y in 0..self.size {
            for x in 0..self.size {
                let c = self.modules[y * self.size + x];
                if c {
                    dark += 1;
                }
                if x + 1 < self.size
                    && y + 1 < self.size
                    && c == self.modules[y * self.size + (x + 1)]
                    && c == self.modules[(y + 1) * self.size + x]
                    && c == self.modules[(y + 1) * self.size + (x + 1)]
                {
                    score += 3;
                }
            }
        }
        let total = (self.size * self.size) as isize;
        let diff = (dark as isize * 20 - total * 10).abs();
        let k = (diff + total - 1) / total - 1;
        score + (k.max(0) as usize) * 10
    }
}

const fn mask_bit(mask: usize, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y).is_multiple_of(2),
        1 => y.is_multiple_of(2),
        2 => x.is_multiple_of(3),
        3 => (x + y).is_multiple_of(3),
        4 => ((x / 3) + (y / 2)).is_multiple_of(2),
        5 => (x * y) % 2 + (x * y) % 3 == 0,
        6 => ((x * y) % 2 + (x * y) % 3).is_multiple_of(2),
        _ => (((x + y) % 2) + ((x * y) % 3)).is_multiple_of(2),
    }
}

fn finder_like(line: &[bool]) -> usize {
    const PATTERNS: [[bool; 11]; 2] = [
        [
            true, false, true, true, true, false, true, false, false, false, false,
        ],
        [
            false, false, false, false, true, false, true, true, true, false, true,
        ],
    ];
    let mut padded = Vec::with_capacity(line.len() + 8);
    padded.extend_from_slice(&[false; 4]);
    padded.extend_from_slice(line);
    padded.extend_from_slice(&[false; 4]);
    let mut count = 0usize;
    for win in padded.windows(11) {
        if PATTERNS.iter().any(|pat| win == pat) {
            count += 1;
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_capacity_boundaries_match_iso_18004() {
        for (n, lvl, want) in [
            (17, QrLevel::Low, 1),
            (18, QrLevel::Low, 2),
            (14, QrLevel::Medium, 1),
            (15, QrLevel::Medium, 2),
            (271, QrLevel::Low, 10),
            (272, QrLevel::Low, 11),
            (2953, QrLevel::Low, 40),
        ] {
            let code = QrCode::encode(&"a".repeat(n), lvl).expect("encode");
            assert_eq!(code.version(), want, "n={n} lvl={lvl:?}");
            assert_eq!(code.size(), want * 4 + 17, "n={n} lvl={lvl:?}");
        }
        assert!(QrCode::encode(&"a".repeat(2954), QrLevel::Low).is_err());
    }

    #[test]
    fn function_patterns_and_timing_are_placed() {
        let code = QrCode::encode("sw://pair?daemon=dmn_01&token=t", QrLevel::Medium)
            .expect("encode pair uri");
        let s = code.size();
        for (cx, cy) in [(0, 0), (s - 7, 0), (0, s - 7)] {
            for d in 0..7 {
                for (dx, dy) in [(d, 0), (d, 6), (0, d), (6, d)] {
                    assert!(code.dark(cx + dx, cy + dy), "finder border dark");
                }
            }
            assert!(!code.dark(cx + 1, cy + 1), "finder inner ring light");
            assert!(code.dark(cx + 3, cy + 3), "finder centre dark");
        }
        assert!(code.dark(8, s - 8), "fixed dark module");
        for i in 8..(s - 8) {
            assert_eq!(code.dark(i, 6), i % 2 == 0, "horizontal timing at {i}");
            assert_eq!(code.dark(6, i), i % 2 == 0, "vertical timing at {i}");
        }
    }

    #[test]
    fn reed_solomon_codewords_are_divisible() {
        let data = b"pairing token and more data to protect";
        for degree in [7, 10, 18, 26, 30] {
            let div = rs_divisor(degree);
            let ecc = rs_remainder(data, &div);
            let mut whole = data.to_vec();
            whole.extend_from_slice(&ecc);
            assert!(
                rs_remainder(&whole, &div).iter().all(|&b| b == 0),
                "degree {degree} codeword remainder must be zero"
            );
        }
    }

    #[test]
    fn rgba_output_includes_pure_white_quiet_zone_and_black_finders() {
        let uri = "sw://pair?daemon=dmn_01H&token=tok_abc&tls_pin=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef&addrs=192.168.1.10:7777&iroh=node123&relays=https://relay.example";
        let code = QrCode::encode(uri, QrLevel::Low).expect("encode");
        let (w, h, rgba) = code.to_rgba(QUIET_MODULES).expect("rgba");
        assert_eq!(w, h);
        assert_eq!(w as usize, code.size() + QUIET_MODULES * 2);
        // Top-left quiet corner must be opaque pure white.
        assert_eq!(&rgba[0..4], &[255, 255, 255, 255]);
        // First finder module at (QUIET_MODULES, QUIET_MODULES) must be opaque pure black.
        let px = (QUIET_MODULES * w as usize + QUIET_MODULES) * 4;
        assert_eq!(&rgba[px..px + 4], &[0, 0, 0, 255]);
        assert!(code.mask() < 8);
    }

    #[test]
    fn display_size_stays_integer_multiple_for_all_40_versions() {
        for ver in 1u32..=40 {
            let side = ver * 4 + 17 + (QUIET_MODULES as u32) * 2;
            let px = qr_display_px(side) as u32;
            assert_eq!(
                px % side,
                0,
                "v{ver} side={side} px={px} must be integer multiple"
            );
            assert!(px <= 200, "v{ver} side={side} px={px} exceeds 200px budget");
        }
    }
}
