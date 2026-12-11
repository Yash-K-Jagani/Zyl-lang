//! Ed25519 signatures (RFC 8032), implemented on TweetNaCl's 16-limb
//! field arithmetic. Only the pieces release signing needs are exposed:
//! derive a public key from a 32-byte seed, sign, verify.

use crate::sha512::sha512;

type Gf = [i64; 16];
type Point = [Gf; 4];

const GF0: Gf = [0; 16];
const GF1: Gf = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
const D: Gf = [
    0x78a3, 0x1359, 0x4dca, 0x75eb, 0xd8ab, 0x4141, 0x0a4d, 0x0070, 0xe898, 0x7779, 0x4079, 0x8cc7,
    0xfe73, 0x2b6f, 0x6cee, 0x5203,
];
const D2: Gf = [
    0xf159, 0x26b2, 0x9b94, 0xebd6, 0xb156, 0x8283, 0x149a, 0x00e0, 0xd130, 0xeef3, 0x80f2, 0x198e,
    0xfce7, 0x56df, 0xd9dc, 0x2406,
];
const X: Gf = [
    0xd51a, 0x8f25, 0x2d60, 0xc956, 0xa7b2, 0x9525, 0xc760, 0x692c, 0xdc5c, 0xfdd6, 0xe231, 0xc0a4,
    0x53fe, 0xcd6e, 0x36d3, 0x2169,
];
const Y: Gf = [
    0x6658, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666, 0x6666,
    0x6666, 0x6666, 0x6666, 0x6666,
];
const I: Gf = [
    0xa0b0, 0x4a0e, 0x1b27, 0xc4ee, 0xe478, 0xad2f, 0x1806, 0x2f43, 0xd7a7, 0x3dfb, 0x0099, 0x2b4d,
    0xdf0b, 0x4fc1, 0x2480, 0x2b83,
];

/// The order of the base point, little-endian byte limbs.
const L: [i64; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

fn car25519(o: &mut Gf) {
    for i in 0..16 {
        o[i] += 1 << 16;
        let c = o[i] >> 16;
        let idx = if i < 15 { i + 1 } else { 0 };
        let fold = if i == 15 { 37 * (c - 1) } else { 0 };
        o[idx] += c - 1 + fold;
        o[i] -= c << 16;
    }
}

fn sel25519(p: &mut Gf, q: &mut Gf, b: u8) {
    let c = !(i64::from(b) - 1);
    for i in 0..16 {
        let t = c & (p[i] ^ q[i]);
        p[i] ^= t;
        q[i] ^= t;
    }
}

fn pack25519(o: &mut [u8; 32], n: &Gf) {
    let mut t = *n;
    car25519(&mut t);
    car25519(&mut t);
    car25519(&mut t);
    for _ in 0..2 {
        let mut m = GF0;
        m[0] = t[0] - 0xffed;
        for i in 1..15 {
            m[i] = t[i] - 0xffff - ((m[i - 1] >> 16) & 1);
            m[i - 1] &= 0xffff;
        }
        m[15] = t[15] - 0x7fff - ((m[14] >> 16) & 1);
        let b = ((m[15] >> 16) & 1) as u8;
        m[14] &= 0xffff;
        sel25519(&mut t, &mut m, 1 - b);
    }
    for i in 0..16 {
        o[2 * i] = (t[i] & 0xff) as u8;
        o[2 * i + 1] = ((t[i] >> 8) & 0xff) as u8;
    }
}

fn neq25519(a: &Gf, b: &Gf) -> bool {
    let mut c = [0u8; 32];
    let mut d = [0u8; 32];
    pack25519(&mut c, a);
    pack25519(&mut d, b);
    c != d
}

fn par25519(a: &Gf) -> u8 {
    let mut d = [0u8; 32];
    pack25519(&mut d, a);
    d[0] & 1
}

fn unpack25519(o: &mut Gf, n: &[u8; 32]) {
    for i in 0..16 {
        o[i] = i64::from(n[2 * i]) + (i64::from(n[2 * i + 1]) << 8);
    }
    o[15] &= 0x7fff;
}

fn add_gf(a: &Gf, b: &Gf) -> Gf {
    let mut out = GF0;
    for i in 0..16 {
        out[i] = a[i] + b[i];
    }
    out
}

fn sub_gf(a: &Gf, b: &Gf) -> Gf {
    let mut out = GF0;
    for i in 0..16 {
        out[i] = a[i] - b[i];
    }
    out
}

fn mul_gf(a: &Gf, b: &Gf) -> Gf {
    let mut t = [0i64; 31];
    for i in 0..16 {
        for j in 0..16 {
            t[i + j] += a[i] * b[j];
        }
    }
    for i in 0..15 {
        t[i] += 38 * t[i + 16];
    }
    let mut out = GF0;
    out.copy_from_slice(&t[..16]);
    car25519(&mut out);
    car25519(&mut out);
    out
}

fn sq_gf(a: &Gf) -> Gf {
    mul_gf(a, a)
}

fn inv25519(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=253).rev() {
        c = sq_gf(&c);
        if a != 2 && a != 4 {
            c = mul_gf(&c, i);
        }
    }
    c
}

fn pow2523(i: &Gf) -> Gf {
    let mut c = *i;
    for a in (0..=250).rev() {
        c = sq_gf(&c);
        if a != 1 {
            c = mul_gf(&c, i);
        }
    }
    c
}

fn point_add(p: &mut Point, q: &Point) {
    let mut a = sub_gf(&p[1], &p[0]);
    let t0 = sub_gf(&q[1], &q[0]);
    a = mul_gf(&a, &t0);
    let mut b = add_gf(&p[0], &p[1]);
    let t1 = add_gf(&q[0], &q[1]);
    b = mul_gf(&b, &t1);
    let c = mul_gf(&mul_gf(&p[3], &q[3]), &D2);
    let mut d = mul_gf(&p[2], &q[2]);
    d = add_gf(&d, &d);
    let e = sub_gf(&b, &a);
    let f = sub_gf(&d, &c);
    let g = add_gf(&d, &c);
    let h = add_gf(&b, &a);
    p[0] = mul_gf(&e, &f);
    p[1] = mul_gf(&h, &g);
    p[2] = mul_gf(&g, &f);
    p[3] = mul_gf(&e, &h);
}

fn cswap(p: &mut Point, q: &mut Point, b: u8) {
    for i in 0..4 {
        sel25519(&mut p[i], &mut q[i], b);
    }
}

fn pack_point(r: &mut [u8; 32], p: &Point) {
    let zi = inv25519(&p[2]);
    let tx = mul_gf(&p[0], &zi);
    let ty = mul_gf(&p[1], &zi);
    pack25519(r, &ty);
    r[31] ^= par25519(&tx) << 7;
}

fn scalarmult(p: &mut Point, q: &mut Point, s: &[u8; 32]) {
    *p = [GF0, GF1, GF1, GF0];
    for i in (0..=255).rev() {
        let b = (s[i / 8] >> (i & 7)) & 1;
        cswap(p, q, b);
        point_add(q, p);
        let copy = *p;
        point_add(p, &copy);
        cswap(p, q, b);
    }
}

fn scalarbase(p: &mut Point, s: &[u8; 32]) {
    let mut q = [GF0; 4];
    q[0] = X;
    q[1] = Y;
    q[2] = GF1;
    q[3] = mul_gf(&X, &Y);
    scalarmult(p, &mut q, s);
}

fn unpackneg(r: &mut Point, p: &[u8; 32]) -> bool {
    r[2] = GF1;
    unpack25519(&mut r[1], p);
    let mut num = sq_gf(&r[1]);
    let mut den = mul_gf(&num, &D);
    num = sub_gf(&num, &r[2]);
    den = add_gf(&r[2], &den);

    let den2 = sq_gf(&den);
    let den4 = sq_gf(&den2);
    let den6 = mul_gf(&den4, &den2);
    let mut t = mul_gf(&mul_gf(&den6, &num), &den);

    t = pow2523(&t);
    t = mul_gf(&mul_gf(&mul_gf(&t, &num), &den), &den);
    r[0] = mul_gf(&t, &den);

    let mut chk = mul_gf(&sq_gf(&r[0]), &den);
    if neq25519(&chk, &num) {
        r[0] = mul_gf(&r[0], &I);
    }

    chk = mul_gf(&sq_gf(&r[0]), &den);
    if neq25519(&chk, &num) {
        return true;
    }

    if par25519(&r[0]) == (p[31] >> 7) {
        r[0] = sub_gf(&GF0, &r[0]);
    }

    r[3] = mul_gf(&r[0], &r[1]);
    false
}

fn mod_l(r: &mut [u8], x: &mut [i128; 64]) {
    let mut carry: i128;
    let mut j;
    for i in (32..64).rev() {
        carry = 0;
        j = i - 32;
        while j < i - 12 {
            x[j] += carry - 16 * x[i] * i128::from(L[j - (i - 32)]);
            carry = (x[j] + 128) >> 8;
            x[j] -= carry << 8;
            j += 1;
        }
        x[j] += carry;
        x[i] = 0;
    }
    carry = 0;
    for j in 0..32 {
        x[j] += carry - (x[31] >> 4) * i128::from(L[j]);
        carry = x[j] >> 8;
        x[j] &= 255;
    }
    for j in 0..32 {
        x[j] -= carry * i128::from(L[j]);
    }
    for i in 0..32 {
        x[i + 1] += x[i] >> 8;
        r[i] = (x[i] & 255) as u8;
    }
}

fn reduce(r: &mut [u8; 64]) {
    let mut x = [0i128; 64];
    for i in 0..64 {
        x[i] = i128::from(r[i]);
    }
    r.fill(0);
    mod_l(r, &mut x);
}

/// The public key for a 32-byte Ed25519 seed.
pub fn public_key(seed: &[u8; 32]) -> [u8; 32] {
    let digest = sha512(&[seed]);
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&digest[..32]);
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;
    let mut point = [GF0; 4];
    scalarbase(&mut point, &scalar);
    let mut public = [0u8; 32];
    pack_point(&mut public, &point);
    public
}

/// Sign `message` with a 32-byte seed.
pub fn sign(seed: &[u8; 32], message: &[u8]) -> [u8; 64] {
    let public = public_key(seed);
    let digest = sha512(&[seed]);
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&digest[..32]);
    scalar[0] &= 248;
    scalar[31] &= 127;
    scalar[31] |= 64;

    let mut nonce = sha512(&[&digest[32..], message]);
    reduce(&mut nonce);
    let mut point = [GF0; 4];
    let mut nonce_scalar = [0u8; 32];
    nonce_scalar.copy_from_slice(&nonce[..32]);
    scalarbase(&mut point, &nonce_scalar);
    let mut r = [0u8; 32];
    pack_point(&mut r, &point);

    let mut hash = sha512(&[&r, &public, message]);
    reduce(&mut hash);

    let mut x = [0i128; 64];
    for i in 0..32 {
        x[i] = i128::from(nonce[i]);
    }
    for i in 0..32 {
        for j in 0..32 {
            x[i + j] += i128::from(hash[i]) * i128::from(scalar[j]);
        }
    }
    let mut s = [0u8; 64];
    mod_l(&mut s, &mut x);

    let mut signature = [0u8; 64];
    signature[..32].copy_from_slice(&r);
    signature[32..].copy_from_slice(&s[..32]);
    signature
}

/// Verify a detached Ed25519 signature.
pub fn verify(public: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let mut r = [0u8; 32];
    r.copy_from_slice(&signature[..32]);
    let mut s = [0u8; 32];
    s.copy_from_slice(&signature[32..]);

    let mut q = [GF0; 4];
    if unpackneg(&mut q, public) {
        return false;
    }
    let mut hash = sha512(&[&r, public, message]);
    reduce(&mut hash);
    let mut scalar = [0u8; 32];
    scalar.copy_from_slice(&hash[..32]);

    let mut p = [GF0; 4];
    scalarmult(&mut p, &mut q, &scalar);
    let mut base = [GF0; 4];
    scalarbase(&mut base, &s);
    point_add(&mut p, &base);

    let mut check = [0u8; 32];
    pack_point(&mut check, &p);
    check == r
}

/// Fill `seed` from the operating system's entropy source.
pub fn random_seed() -> std::io::Result<[u8; 32]> {
    let mut seed = [0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut seed)?;
    }
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn SystemFunction036(buffer: *mut u8, length: u32) -> u8;
        }
        let ok = unsafe { SystemFunction036(seed.as_mut_ptr(), seed.len() as u32) };
        if ok == 0 {
            return Err(std::io::Error::other("RtlGenRandom failed"));
        }
    }
    Ok(seed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&text[index..index + 2], 16).unwrap())
            .collect()
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn fixed<const N: usize>(bytes: &[u8]) -> [u8; N] {
        let mut out = [0u8; N];
        out.copy_from_slice(bytes);
        out
    }

    // RFC 8032 section 7.1.
    const EMPTY_SEED: &str = "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60";
    const EMPTY_PUBLIC: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const EMPTY_SIGNATURE: &str = "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b";

    const ONE_SEED: &str = "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb";
    const ONE_PUBLIC: &str = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c";
    const ONE_SIGNATURE: &str = "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00";

    #[test]
    fn basepoint_encoding() {
        let mut q = [GF0; 4];
        q[0] = X;
        q[1] = Y;
        q[2] = GF1;
        q[3] = mul_gf(&X, &Y);
        let mut encoded = [0u8; 32];
        pack_point(&mut encoded, &q);
        assert_eq!(
            hex(&encoded),
            "5866666666666666666666666666666666666666666666666666666666666666"
        );
    }

    #[test]
    fn field_one_packs() {
        let mut encoded = [0u8; 32];
        pack25519(&mut encoded, &GF1);
        assert_eq!(
            hex(&encoded),
            "0100000000000000000000000000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn scalar_one_is_basepoint() {
        let mut scalar = [0u8; 32];
        scalar[0] = 1;
        let mut point = [GF0; 4];
        scalarbase(&mut point, &scalar);
        let mut encoded = [0u8; 32];
        pack_point(&mut encoded, &point);
        assert_eq!(
            hex(&encoded),
            "5866666666666666666666666666666666666666666666666666666666666666"
        );
    }

    #[test]
    fn double_basepoint() {
        let mut scalar = [0u8; 32];
        scalar[0] = 2;
        let mut point = [GF0; 4];
        scalarbase(&mut point, &scalar);
        let mut encoded = [0u8; 32];
        pack_point(&mut encoded, &point);
        assert_eq!(
            hex(&encoded),
            "c9a3f86aae465f0e56513864510f3997561fa2c9e85ea21dc2292309f3cd6022"
        );
    }

    #[test]
    fn field_arithmetic_small() {
        let mut two = GF0;
        two[0] = 2;
        let mut three = GF0;
        three[0] = 3;
        let mut encoded = [0u8; 32];
        pack25519(&mut encoded, &mul_gf(&two, &three));
        assert_eq!(
            hex(&encoded),
            "0600000000000000000000000000000000000000000000000000000000000000"
        );
        let mut six = GF0;
        six[0] = 6;
        let inverse = inv25519(&six);
        pack25519(&mut encoded, &mul_gf(&six, &inverse));
        assert_eq!(
            hex(&encoded),
            "0100000000000000000000000000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn identity_plus_basepoint() {
        let mut q = [GF0; 4];
        q[0] = X;
        q[1] = Y;
        q[2] = GF1;
        q[3] = mul_gf(&X, &Y);
        let mut identity = [GF0, GF1, GF1, GF0];
        point_add(&mut identity, &q);
        let mut encoded = [0u8; 32];
        pack_point(&mut encoded, &identity);
        assert_eq!(
            hex(&encoded),
            "5866666666666666666666666666666666666666666666666666666666666666"
        );
    }

    #[test]
    fn empty_message_vector() {
        let seed = fixed::<32>(&unhex(EMPTY_SEED));
        assert_eq!(hex(&public_key(&seed)), EMPTY_PUBLIC);
        let signature = sign(&seed, b"");
        assert_eq!(hex(&signature), EMPTY_SIGNATURE);
        assert!(verify(
            &fixed::<32>(&unhex(EMPTY_PUBLIC)),
            b"",
            &fixed::<64>(&unhex(EMPTY_SIGNATURE))
        ));
    }

    #[test]
    fn one_byte_message_vector() {
        let seed = fixed::<32>(&unhex(ONE_SEED));
        assert_eq!(hex(&public_key(&seed)), ONE_PUBLIC);
        let message = unhex("72");
        let signature = sign(&seed, &message);
        assert_eq!(hex(&signature), ONE_SIGNATURE);
        assert!(verify(
            &fixed::<32>(&unhex(ONE_PUBLIC)),
            &message,
            &fixed::<64>(&unhex(ONE_SIGNATURE))
        ));
    }

    #[test]
    fn tampering_fails() {
        let seed = fixed::<32>(&unhex(ONE_SEED));
        let public = public_key(&seed);
        let signature = sign(&seed, b"payload");
        assert!(verify(&public, b"payload", &signature));
        assert!(!verify(&public, b"payloae", &signature));
        let mut broken = signature;
        broken[0] ^= 1;
        assert!(!verify(&public, b"payload", &broken));
    }
}
