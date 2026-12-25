// SPDX-License-Identifier: GPL-3.0-or-later

use crate::protocol::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Catalogue,
    Stat,
    Read,
    Stats,
    MirrorRead,
    MirrorPlan,
    Packages,
    PackageRead,
    Telemetry,
    SsdPlan,
}

pub fn classify(request: &Request) -> Result<Operation, u32> {
    let np = request.payload.len();
    let n = request.length;
    let off = request.offset;

    match request.op {
        OP_CATALOG if np == 0 && n == 0 => Ok(Operation::Catalogue),

        OP_STAT if np > 0 && n == 0 => Ok(Operation::Stat),

        OP_READ if np > 0 => Ok(Operation::Read),

        OP_STATS if np == 0 && n == 0 => Ok(Operation::Stats),

        OP_MIRROR_READ if np > 0 => Ok(Operation::MirrorRead),

        OP_MIRROR_PLAN if np > 0 && n == 0 && off == 0 => Ok(Operation::MirrorPlan),

        OP_PACKAGES if np == 0 && n == 0 && off == 0 => Ok(Operation::Packages),

        OP_PACKAGE_READ if np == 64 && n > 0 => Ok(Operation::PackageRead),

        OP_TELEMETRY if np > 0 && n == 0 && off == 0 => Ok(Operation::Telemetry),

        OP_SSD_PLAN if np > 0 && n == 0 && off == 0 => Ok(Operation::SsdPlan),

        _ => Err(STATUS_INVALID),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(op: u32, np: usize, length: u32, offset: u64) -> Request {
        Request {
            op,
            id: 1,
            offset,
            length,
            payload: vec![0; np],
        }
    }

    #[test]
    fn legacy_operations() {
        let cases = [
            (OP_CATALOG, 0, 0, 0, Operation::Catalogue),
            (OP_STAT, 8, 0, 0, Operation::Stat),
            (OP_READ, 8, 256, 0, Operation::Read),
            (OP_STATS, 0, 0, 0, Operation::Stats),
            (OP_MIRROR_READ, 8, 256, 0, Operation::MirrorRead),
            (OP_MIRROR_PLAN, 8, 0, 0, Operation::MirrorPlan),
            (OP_PACKAGES, 0, 0, 0, Operation::Packages),
            (OP_PACKAGE_READ, 64, 256, 0, Operation::PackageRead),
            (OP_TELEMETRY, 64, 0, 0, Operation::Telemetry),
            (OP_SSD_PLAN, 64, 0, 0, Operation::SsdPlan),
        ];

        for (op, np, n, off, expected) in cases {
            assert_eq!(classify(&request(op, np, n, off)), Ok(expected));
        }
    }

    #[test]
    fn preserves_legacy_offset_behavior() {
        for op in [OP_CATALOG, OP_STATS] {
            assert!(classify(&request(op, 0, 0, 123)).is_ok());
        }

        assert!(classify(&request(OP_STAT, 8, 0, 123)).is_ok());
    }

    #[test]
    fn zero_length_read_is_valid() {
        for op in [OP_READ, OP_MIRROR_READ] {
            assert!(classify(&request(op, 8, 0, 123)).is_ok());
        }
    }

    #[test]
    fn invalid_requests() {
        let cases = [
            (99, 0, 0, 0),
            (OP_READ, 0, 256, 0),
            (OP_STAT, 8, 256, 0),
            (OP_CATALOG, 8, 0, 0),
            (OP_STATS, 0, 256, 0),
            (OP_MIRROR_PLAN, 8, 0, 1),
            (OP_PACKAGES, 0, 0, 1),
            (OP_PACKAGE_READ, 63, 256, 0),
            (OP_PACKAGE_READ, 64, 0, 0),
            (OP_TELEMETRY, 0, 0, 0),
            (OP_TELEMETRY, 8, 1, 0),
            (OP_TELEMETRY, 8, 0, 1),
            (OP_SSD_PLAN, 8, 0, 1),
        ];

        for (op, np, n, off) in cases {
            assert_eq!(classify(&request(op, np, n, off)), Err(STATUS_INVALID));
        }
    }
}
