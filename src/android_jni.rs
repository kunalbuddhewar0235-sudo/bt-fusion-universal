//! JNI exports for the Android AAR. All protocol and capability logic stays in Rust.

use crate::bridge::{AndroidGattBridgeConfig, AndroidSocketBridgeConfig, BridgeError, RustBridgeSession};
use crate::capability::{Phy, TransportKind, Workload};
use jni::objects::{JByteArray, JObject};
use jni::sys::{jboolean, jint, jlong, jobjectArray};
use jni::JNIEnv;
use std::sync::Mutex;

fn throw_java(env: &mut JNIEnv, class: &str, message: &str) {
    let _ = env.throw_new(class, message);
}

fn with_session<T>(
    handle: jlong,
    operation: impl FnOnce(&mut RustBridgeSession) -> Result<T, BridgeError>,
) -> Result<T, BridgeError> {
    if handle == 0 {
        return Err(BridgeError("Rust bridge session is closed".into()));
    }

    // SAFETY: nativeCreateSession allocates this exact Mutex and Kotlin serializes calls
    // with @Synchronized; nativeDestroySession runs only after the Kotlin handle is cleared.
    let mutex = unsafe { &*(handle as *const Mutex<RustBridgeSession>) };
    let mut session = mutex
        .lock()
        .map_err(|_| BridgeError("Rust bridge session lock was poisoned".into()))?;
    operation(&mut session)
}

fn java_byte_array_list(
    env: &mut JNIEnv,
    values: Vec<Vec<u8>>,
) -> jni::errors::Result<jobjectArray> {
    let result = env.new_object_array(values.len() as jint, "[B", JObject::null())?;
    for (index, value) in values.iter().enumerate() {
        let item = env.byte_array_from_slice(value)?;
        env.set_object_array_element(&result, index as jint, item)?;
    }
    Ok(result.into_raw())
}

fn workload_from_int(value: jint) -> Option<Workload> {
    match value {
        0 => Some(Workload::Interactive),
        1 => Some(Workload::Balanced),
        2 => Some(Workload::Bulk),
        3 => Some(Workload::RangeReliable),
        4 => Some(Workload::Media),
        _ => None,
    }
}

fn phy_from_int(value: jint) -> Option<Phy> {
    match value {
        0 => Some(Phy::Le1M),
        1 => Some(Phy::Le2M),
        2 => Some(Phy::LeCoded),
        _ => None,
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeCreateSession(
    mut env: JNIEnv,
    _this: JObject,
    stream_id: jint,
    workload: jint,
    ble_supported: jboolean,
    bluetooth_enabled: jboolean,
    le2m_supported: jboolean,
    le_coded_supported: jboolean,
    le_hdt_supported: jboolean,
    hdt_phy_mask_available: jboolean,
    data_length_extension_supported: jboolean,
    extended_advertising_supported: jboolean,
    eatt_supported: jboolean,
    le_isochronous_supported: jboolean,
    shorter_connection_interval_supported: jboolean,
    att_mtu: jint,
    active_tx_phy: jint,
    active_rx_phy: jint,
) -> jlong {
    let Some(workload) = workload_from_int(workload) else {
        throw_java(&mut env, "java/lang/IllegalArgumentException", "Unknown Rust bridge workload");
        return 0;
    };

    let config = AndroidGattBridgeConfig {
        ble_supported: ble_supported != 0,
        bluetooth_enabled: bluetooth_enabled != 0,
        le2m_supported: le2m_supported != 0,
        le_coded_supported: le_coded_supported != 0,
        le_hdt_supported: le_hdt_supported != 0,
        hdt_phy_mask_available: hdt_phy_mask_available != 0,
        data_length_extension_supported: data_length_extension_supported != 0,
        extended_advertising_supported: extended_advertising_supported != 0,
        eatt_supported: eatt_supported != 0,
        le_isochronous_supported: le_isochronous_supported != 0,
        shorter_connection_interval_supported: shorter_connection_interval_supported != 0,
        att_mtu: (23..=517)
            .contains(&att_mtu)
            .then_some(att_mtu as u16),
        active_tx_phy: phy_from_int(active_tx_phy),
        active_rx_phy: phy_from_int(active_rx_phy),
    };

    match RustBridgeSession::new(config, workload, stream_id as u32) {
        Ok(session) => Box::into_raw(Box::new(Mutex::new(session))) as jlong,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            0
        }
    }
}



#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeCreateSocketSession(
    mut env: JNIEnv,
    _this: JObject,
    stream_id: jint,
    workload: jint,
    transport_kind: jint,
) -> jlong {
    let Some(workload) = workload_from_int(workload) else {
        throw_java(&mut env, "java/lang/IllegalArgumentException", "Unknown Rust bridge workload");
        return 0;
    };
    let transport = match transport_kind {
        1 => TransportKind::LeL2capCoc,
        2 => TransportKind::ClassicRfcomm,
        _ => {
            throw_java(&mut env, "java/lang/IllegalArgumentException", "Socket transport must be LE L2CAP CoC or Classic RFCOMM");
            return 0;
        }
    };
    match RustBridgeSession::new_for_socket(
        AndroidSocketBridgeConfig { transport },
        workload,
        stream_id as u32,
    ) {
        Ok(session) => Box::into_raw(Box::new(Mutex::new(session))) as jlong,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeUpdateCapabilities(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
    ble_supported: jboolean,
    bluetooth_enabled: jboolean,
    le2m_supported: jboolean,
    le_coded_supported: jboolean,
    le_hdt_supported: jboolean,
    hdt_phy_mask_available: jboolean,
    data_length_extension_supported: jboolean,
    extended_advertising_supported: jboolean,
    eatt_supported: jboolean,
    le_isochronous_supported: jboolean,
    shorter_connection_interval_supported: jboolean,
    att_mtu: jint,
    active_tx_phy: jint,
    active_rx_phy: jint,
) -> jboolean {
    let config = AndroidGattBridgeConfig {
        ble_supported: ble_supported != 0,
        bluetooth_enabled: bluetooth_enabled != 0,
        le2m_supported: le2m_supported != 0,
        le_coded_supported: le_coded_supported != 0,
        le_hdt_supported: le_hdt_supported != 0,
        hdt_phy_mask_available: hdt_phy_mask_available != 0,
        data_length_extension_supported: data_length_extension_supported != 0,
        extended_advertising_supported: extended_advertising_supported != 0,
        eatt_supported: eatt_supported != 0,
        le_isochronous_supported: le_isochronous_supported != 0,
        shorter_connection_interval_supported: shorter_connection_interval_supported != 0,
        att_mtu: (23..=517).contains(&att_mtu).then_some(att_mtu as u16),
        active_tx_phy: phy_from_int(active_tx_phy),
        active_rx_phy: phy_from_int(active_rx_phy),
    };

    match with_session(handle, |session| session.update_runtime_config(config)) {
        Ok(()) => 1,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeDestroySession(
    _env: JNIEnv,
    _this: JObject,
    handle: jlong,
) {
    if handle != 0 {
        // SAFETY: this handle was returned by Box::into_raw in nativeCreateSession and
        // the Kotlin owner clears it before calling this function, preventing a second drop.
        unsafe {
            drop(Box::from_raw(handle as *mut Mutex<RustBridgeSession>));
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativePushIncomingFrame(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
    frame: JByteArray,
) {
    let bytes = match env.convert_byte_array(frame) {
        Ok(bytes) => bytes,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalArgumentException", &error.to_string());
            return;
        }
    };
    if let Err(error) = with_session(handle, |session| session.push_incoming_frame(&bytes)) {
        throw_java(&mut env, "java/lang/IllegalArgumentException", &error.to_string());
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativePollOutgoingFrames(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
    max_frames: jint,
) -> jobjectArray {
    let frames = match with_session(handle, |session| {
        let count = usize::try_from(max_frames)
            .map_err(|_| BridgeError("maxFrames must be positive".into()))?;
        session.poll_outgoing_frames(count)
    }) {
        Ok(frames) => frames,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            return std::ptr::null_mut();
        }
    };

    match java_byte_array_list(&mut env, frames) {
        Ok(array) => array,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeEnqueueMessage(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
    lane: jint,
    payload: JByteArray,
    ttl_millis: jlong,
) -> jlong {
    let bytes = match env.convert_byte_array(payload) {
        Ok(bytes) => bytes,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalArgumentException", &error.to_string());
            return -1;
        }
    };
    let ttl = match u64::try_from(ttl_millis) {
        Ok(value) => value,
        Err(_) => {
            throw_java(&mut env, "java/lang/IllegalArgumentException", "ttlMillis cannot be negative");
            return -1;
        }
    };
    let lane = match u8::try_from(lane) {
        Ok(lane) => lane,
        Err(_) => {
            throw_java(&mut env, "java/lang/IllegalArgumentException", "lane is out of range");
            return -1;
        }
    };
    match with_session(handle, |session| {
        session.enqueue_message(lane, bytes, ttl)
    }) {
        Ok(sequence) => sequence as u64 as jlong,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            -1
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativePollIncomingMessages(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
    max_messages: jint,
) -> jobjectArray {
    let messages = match with_session(handle, |session| {
        let count = usize::try_from(max_messages)
            .map_err(|_| BridgeError("maxMessages must be positive".into()))?;
        session.poll_incoming_messages(count)
    }) {
        Ok(messages) => messages,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            return std::ptr::null_mut();
        }
    };

    let packed = messages
        .into_iter()
        .map(|message| {
            let mut bytes = Vec::with_capacity(5 + message.payload.len());
            bytes.push(message.lane as u8);
            bytes.extend_from_slice(&message.sequence.to_le_bytes());
            bytes.extend_from_slice(&message.payload);
            bytes
        })
        .collect();
    match java_byte_array_list(&mut env, packed) {
        Ok(array) => array,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeIsNegotiated(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
) -> jboolean {
    match with_session(handle, |session| Ok(session.is_negotiated())) {
        Ok(true) => 1,
        Ok(false) => 0,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_btfusion_android_JniRustCoreFrameBridge_nativeNegotiatedFeatureMask(
    mut env: JNIEnv,
    _this: JObject,
    handle: jlong,
) -> jlong {
    match with_session(handle, |session| Ok(session.negotiated_feature_mask())) {
        Ok(mask) => mask as jlong,
        Err(error) => {
            throw_java(&mut env, "java/lang/IllegalStateException", &error.to_string());
            0
        }
    }
}
