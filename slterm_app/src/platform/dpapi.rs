//! Windows DPAPI CurrentUser 封装：恢复点正文本机加密，不需要重输口令。
//!
//! 只做加密原语；恢复点结构、指纹与回滚规则归 `encrypted_backup::recovery`。

use std::io;

use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use zeroize::Zeroizing;

fn input_blob(bytes: &[u8]) -> CRYPT_INTEGER_BLOB {
    CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    }
}

fn take_output(output: CRYPT_INTEGER_BLOB) -> Zeroizing<Vec<u8>> {
    // SAFETY: CryptProtectData/CryptUnprotectData 用 LocalAlloc 返回输出；
    // 复制进清零句柄后先在原缓冲写零再 LocalFree；空指针 + 0 长度视为空。
    unsafe {
        let bytes = if output.pbData.is_null() || output.cbData == 0 {
            Zeroizing::new(Vec::new())
        } else {
            let length = output.cbData as usize;
            let mut copy = vec![0_u8; length];
            std::ptr::copy_nonoverlapping(output.pbData, copy.as_mut_ptr(), length);
            Zeroizing::new(copy)
        };
        if !output.pbData.is_null() {
            std::ptr::write_bytes(output.pbData, 0, output.cbData as usize);
            let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        }
        bytes
    }
}

/// DPAPI CurrentUser 加密：绑定当前用户账户，其他账户无法解密。
pub(crate) fn protect(plaintext: &[u8]) -> io::Result<Vec<u8>> {
    let input = input_blob(plaintext);
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 输入/输出 blob 均由本函数持有；不弹 UI，避免恢复流程阻塞前台。
    unsafe {
        CryptProtectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(io::Error::other)?;
    }
    Ok(take_output(output).to_vec())
}

/// DPAPI CurrentUser 解密：密文被篡改或跨账户时返回错误；明文由清零句柄持有。
pub(crate) fn unprotect(ciphertext: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    let input = input_blob(ciphertext);
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: 同 protect；输出由 LocalFree 回收。
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(io::Error::other)?;
    }
    Ok(take_output(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 真实 DPAPI 往返：明文零散落、密文可解密回原文、篡改被拒绝。
    #[test]
    fn dpapi_current_user_round_trip_and_tamper_rejection() {
        let plaintext = b"recovery point body";
        let packet = protect(plaintext).unwrap();
        assert_ne!(packet, plaintext, "密文不得包含明文");
        let plain = unprotect(&packet).unwrap();
        let _: &Zeroizing<Vec<u8>> = &plain;
        assert_eq!(plain.as_slice(), plaintext);

        let mut tampered = packet.clone();
        let middle = tampered.len() / 2;
        tampered[middle] ^= 0xff;
        assert!(unprotect(&tampered).is_err(), "篡改密文必须拒绝解密");
        assert!(unprotect(b"not-a-dpapi-packet").is_err());
    }
}
