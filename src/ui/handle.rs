/// Generational window identifier passed across the Luau boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WindowId {
    pub index: u16,
    pub generation: u16,
}

impl WindowId {
    pub fn encode(self) -> i32 {
        (((self.generation as u32) << 16) | (self.index as u32)) as i32
    }

    pub fn decode(raw: i32) -> Option<Self> {
        let bits = raw as u32;
        let generation = (bits >> 16) as u16;
        if generation == 0 {
            return None;
        }
        Some(Self {
            index: bits as u16,
            generation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_id_roundtrips() {
        let id = WindowId {
            index: 17,
            generation: 42,
        };
        assert_eq!(WindowId::decode(id.encode()), Some(id));
        assert_eq!(WindowId::decode(0), None);
    }
}
