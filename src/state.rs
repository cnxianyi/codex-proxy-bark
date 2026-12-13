use gateway_plugin_sdk::{
    ErrorCode, PluginFault,
    call::host::{self, StateDeleteResult, StateGetResult, StatePutResult},
    client::{HostClient, SessionError},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::json;

fn invalid() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "宿主返回的插件状态无效")
}

/// 同一轮中逐条确认通知，每次写入都使用上一次读取或写入返回的版本。
pub struct Checkpoint<'a, T> {
    host: &'a HostClient,
    namespace: &'static str,
    key: &'a str,
    version: Option<u64>,
    pub value: T,
}

impl<'a, T> Checkpoint<'a, T>
where
    T: Default + DeserializeOwned + Clone + PartialEq + Serialize,
{
    pub async fn load(
        host: &'a HostClient,
        namespace: &'static str,
        key: &'a str,
    ) -> Result<Self, PluginFault> {
        let reply = host
            .call(
                host::STATE_GET,
                json!({"namespace":namespace,"key":key}),
                vec![],
            )
            .await
            .map_err(SessionError::into_plugin_fault)?;
        let stored: StateGetResult = serde_json::from_value(reply.result).map_err(|_| invalid())?;
        let (version, value) = match stored.record {
            Some(record) => (
                Some(record.version),
                serde_json::from_value(record.value).map_err(|_| invalid())?,
            ),
            None => (None, T::default()),
        };
        Ok(Self {
            host,
            namespace,
            key,
            version,
            value,
        })
    }

    pub async fn save(&mut self, state: &T) -> Result<(), PluginFault> {
        if *state == self.value {
            return Ok(());
        }
        if *state == T::default() {
            let params = json!({"namespace": self.namespace, "key": self.key,
                "expected_version": self.version});
            let reply = self
                .host
                .call(host::STATE_DELETE, params, vec![])
                .await
                .map_err(SessionError::into_plugin_fault)?;
            let _: StateDeleteResult =
                serde_json::from_value(reply.result).map_err(|_| invalid())?;
            self.version = None;
            self.value = T::default();
            return Ok(());
        }
        let params = json!({"namespace": self.namespace, "key": self.key,
            "expected_version": self.version, "value": state});
        let reply = self
            .host
            .call(host::STATE_PUT, params, vec![])
            .await
            .map_err(SessionError::into_plugin_fault)?;
        let result: StatePutResult = serde_json::from_value(reply.result).map_err(|_| invalid())?;
        self.version = Some(result.version);
        self.value.clone_from(state);
        Ok(())
    }
}
