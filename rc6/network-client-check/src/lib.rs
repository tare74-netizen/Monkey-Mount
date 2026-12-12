#![allow(dead_code)]
// Compile the actual production client on the Linux host. The only substitute
// is the existing PS5 scanner's metadata parser (no platform dependencies).
#[path = "../../vendor/kraken-runtime/src/network.rs"]
mod network;
mod scan {
    pub fn parse_param(b: &[u8]) -> std::io::Result<(String,String,String)> {
        let v:serde_json::Value=serde_json::from_slice(b).map_err(std::io::Error::other)?;
        let t=v["titleId"].as_str().ok_or_else(||std::io::Error::other("titleId"))?;
        Ok((t.into(),t.into(),"01.000.000".into()))
    }
}

mod storage { pub struct Drive {pub mount:String,pub free:u64} pub fn drives()->Vec<Drive>{vec![Drive{mount:"/data".into(),free:8<<30}]} }

#[path = "../../vendor/kraken-runtime/src/network_cleanup.rs"]
mod network_cleanup;
