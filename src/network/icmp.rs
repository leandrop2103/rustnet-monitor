use std::net::Ipv4Addr;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GetLastError, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    ICMP_ECHO_REPLY, IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PingStatus {
    Success,
    Timeout,
    Error,
}

#[derive(Debug, Clone)]
pub struct PingResult {
    pub target_ip: Ipv4Addr,
    pub rtt_ms: f64,
    pub status: PingStatus,
    pub error_message: Option<String>,
}

/// Executa um teste de conectividade ICMP Echo Request nativo para o IPv4 de destino.
pub fn ping_ipv4(target: Ipv4Addr, timeout: Duration) -> PingResult {
    let handle = unsafe { IcmpCreateFile() };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let err = unsafe { GetLastError() };
        return PingResult {
            target_ip: target,
            rtt_ms: 0.0,
            status: PingStatus::Error,
            error_message: Some(format!("Falha ao inicializar handle ICMP (erro: {})", err)),
        };
    }

    let ip_octets = target.octets();
    // IPAddr no Windows é um u32 em network byte order (little-endian representation dos 4 octetos)
    let ip_addr = u32::from_ne_bytes(ip_octets);

    let send_data = b"RustNetMonitorEchoPayload32Bytes";
    let min_reply_len = size_of::<ICMP_ECHO_REPLY>() + send_data.len() + 32;
    let mut reply_buf = vec![0u64; min_reply_len.div_ceil(size_of::<u64>())];
    let reply_buf_len = (reply_buf.len() * size_of::<u64>()) as u32;

    let timeout_ms = timeout.as_millis().min(u32::MAX as u128) as u32;

    let replies = unsafe {
        IcmpSendEcho(
            handle,
            ip_addr,
            send_data.as_ptr() as *const _,
            send_data.len() as u16,
            std::ptr::null(),
            reply_buf.as_mut_ptr() as *mut _,
            reply_buf_len,
            timeout_ms,
        )
    };

    // Captura GetLastError antes de fechar o handle para não sobrescrever o código de erro Win32
    let last_err = if replies == 0 {
        unsafe { GetLastError() }
    } else {
        0
    };
    unsafe { IcmpCloseHandle(handle) };

    if replies == 0 {
        // 11010 = IP_REQ_TIMED_OUT
        if last_err == 11010 {
            return PingResult {
                target_ip: target,
                rtt_ms: timeout_ms as f64,
                status: PingStatus::Timeout,
                error_message: Some("Tempo limite esgotado (Timeout)".to_string()),
            };
        } else {
            return PingResult {
                target_ip: target,
                rtt_ms: 0.0,
                status: PingStatus::Error,
                error_message: Some(format!("Erro no envio ICMP (código: {})", last_err)),
            };
        }
    }

    let reply = unsafe { std::ptr::read_unaligned(reply_buf.as_ptr() as *const ICMP_ECHO_REPLY) };

    // Status 0 = IP_SUCCESS
    if reply.Status == 0 {
        let rtt = reply.RoundTripTime as f64;
        PingResult {
            target_ip: target,
            rtt_ms: rtt,
            status: PingStatus::Success,
            error_message: None,
        }
    } else if reply.Status == 11010 {
        PingResult {
            target_ip: target,
            rtt_ms: timeout_ms as f64,
            status: PingStatus::Timeout,
            error_message: Some("Tempo limite esgotado".to_string()),
        }
    } else {
        PingResult {
            target_ip: target,
            rtt_ms: 0.0,
            status: PingStatus::Error,
            error_message: Some(format!(
                "Status ICMP diferente de sucesso: {}",
                reply.Status
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ping_loopback() {
        let res = ping_ipv4(Ipv4Addr::new(127, 0, 0, 1), Duration::from_millis(1000));
        assert_eq!(res.status, PingStatus::Success);
        assert!(res.rtt_ms >= 0.0);
    }
}
