// SPDX-License-Identifier: GPL-3.0-or-later

use crate::dispatch::{Operation, classify};
use crate::protocol::Request;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlOperation {
    Telemetry,
    SsdPlan,
}

pub fn classify_control(request: &Request) -> Result<Option<ControlOperation>, u32> {
    match classify(request)? {
        Operation::Telemetry => Ok(Some(ControlOperation::Telemetry)),
        Operation::SsdPlan => Ok(Some(ControlOperation::SsdPlan)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::*;

    fn request(op: u32, payload: Vec<u8>) -> Request {
        Request {
            op,
            id: 1,
            offset: 0,
            length: 0,
            payload,
        }
    }

    #[test]
    fn telemetry_is_control() {
        let r = request(OP_TELEMETRY, vec![1]);

        assert_eq!(classify_control(&r), Ok(Some(ControlOperation::Telemetry)));
    }

    #[test]
    fn ssd_plan_is_control() {
        let r = request(OP_SSD_PLAN, vec![1]);

        assert_eq!(classify_control(&r), Ok(Some(ControlOperation::SsdPlan)));
    }

    #[test]
    fn legacy_read_is_not_control() {
        let r = request(OP_READ, b"test.pak".to_vec());

        assert_eq!(classify_control(&r), Ok(None));
    }

    #[test]
    fn legacy_stats_is_not_control() {
        let r = request(OP_STATS, Vec::new());

        assert_eq!(classify_control(&r), Ok(None));
    }

    #[test]
    fn malformed_control_is_rejected() {
        for op in [OP_TELEMETRY, OP_SSD_PLAN] {
            let r = request(op, Vec::new());

            assert_eq!(classify_control(&r), Err(STATUS_INVALID));
        }
    }

    #[test]
    fn invalid_control_offset_is_rejected() {
        let mut r = request(OP_TELEMETRY, vec![1]);

        r.offset = 1;

        assert_eq!(classify_control(&r), Err(STATUS_INVALID));
    }
}
