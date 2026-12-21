use super::*;

pub(super) fn hash_method(hash: &mut Fnv64, method: &MethodSpec) {
    hash.field(method.name.as_bytes());
    hash.field(method.kind.as_str().as_bytes());
    hash.field(method.input.as_bytes());
    hash.field(method.output.as_bytes());
}

pub(super) struct Fnv64(u64);

impl Fnv64 {
    pub(super) fn new() -> Self {
        Self(0xcbf29ce484222325)
    }

    pub(super) fn field(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
        self.0 ^= 0xff;
        self.0 = self.0.wrapping_mul(0x100000001b3);
    }

    pub(super) fn finish(self) -> u64 {
        self.0
    }
}
