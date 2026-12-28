//! 对照目标 CPR 的运行时兼容声明检查解包后的插件

use gateway_plugin_sdk::Manifest;
use serde::Deserialize;
use std::{env, fs};

#[derive(Deserialize)]
struct Host {
    schema_version: u32,
    manifest_schema_versions: Vec<u32>,
    protocol_versions: Vec<u32>,
    capabilities: Vec<Capability>,
}

#[derive(Deserialize)]
struct Capability {
    capability: String,
    versions: Vec<u32>,
}

#[test]
#[ignore = "scripts/check-cpr supplies the host contract and unpacked plugin"]
fn host_accepts_packaged_plugin() {
    let host: Host =
        serde_json::from_slice(&fs::read(env::var("CPR_CONTRACT").unwrap()).unwrap()).unwrap();
    assert_eq!(host.schema_version, 2, "未知的 CPR 兼容声明格式");
    let version = env::var("CPR_VERSION").unwrap().parse().unwrap();
    let manifest = Manifest::from_json_slice(&fs::read("unpacked/plugin.json").unwrap()).unwrap();
    let package = manifest
        .package_for(&version, env::consts::OS, env::consts::ARCH)
        .expect("请检查宿主版本范围、平台和插件清单");
    assert!(
        host.manifest_schema_versions
            .contains(&manifest.manifest_version),
        "CPR {version} 不支持清单 v{}",
        manifest.manifest_version
    );
    assert!(
        host.protocol_versions.contains(&package.protocol_version),
        "CPR {version} 不支持 RPC v{}",
        package.protocol_version
    );
    for (capability, spec) in &manifest.contributes {
        let id = capability.identifier();
        assert!(
            host.capabilities
                .iter()
                .any(|item| item.capability == id && item.versions.contains(&spec.version)),
            "CPR {version} 不支持 {id} v{}",
            spec.version
        );
    }
    println!(
        "CPR {version}, RPC v{}, plugin v{}",
        package.protocol_version, manifest.version
    );
}
