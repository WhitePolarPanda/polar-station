#[cfg(any(target_os = "macos", test))]
pub(super) fn darwin_route_buffer_contains_change(mut buffer: &[u8]) -> bool {
    const DARWIN_ROUTE_HEADER_PREFIX_LEN: usize = 4;
    const DARWIN_RTM_VERSION: u8 = 5;

    while !buffer.is_empty() {
        if buffer.len() < DARWIN_ROUTE_HEADER_PREFIX_LEN {
            return false;
        }
        let message_len = usize::from(u16::from_ne_bytes([buffer[0], buffer[1]]));
        if message_len < DARWIN_ROUTE_HEADER_PREFIX_LEN || message_len > buffer.len() {
            return false;
        }
        let message_version = buffer[2];
        let message_type = buffer[3];
        if message_version == DARWIN_RTM_VERSION
            && matches!(
                message_type,
                0x01 // RTM_ADD
                    | 0x02 // RTM_DELETE
                    | 0x03 // RTM_CHANGE
                    | 0x0c // RTM_NEWADDR
                    | 0x0d // RTM_DELADDR
                    | 0x0e // RTM_IFINFO
                    | 0x0f // RTM_NEWMADDR
                    | 0x10 // RTM_DELMADDR
                    | 0x12 // RTM_IFINFO2
                    | 0x13 // RTM_NEWMADDR2
            )
        {
            return true;
        }
        buffer = &buffer[message_len..];
    }
    false
}


