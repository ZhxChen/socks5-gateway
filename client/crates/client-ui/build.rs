use aes_gcm::aead::{rand_core::RngCore, OsRng};
use std::{env, fs, path::PathBuf};

// 同一批离线客户端须共享发行密钥。正式构建用 S5_PROFILE_KEY_FILE 指向
// 版本库外的 32 字节随机文件。开发构建仅在当前输出目录保留临时密钥。
// 密钥会进入分发的程序，不能用它抵御控制本机的用户。
fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rerun-if-changed=assets/icon.ico");
        let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("icon.res");
        fs::write(&path, icon_resources(&fs::read("assets/icon.ico").unwrap())).unwrap();
        println!(
            "cargo:rustc-link-arg-bin=socks5-client-ui={}",
            path.display()
        );
    }
    println!("cargo:rerun-if-env-changed=S5_PROFILE_KEY_FILE");
    println!("cargo:rerun-if-env-changed=S5_DISTRIBUTION");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("profile.key");
    if let Some(file) = env::var_os("S5_PROFILE_KEY_FILE") {
        let file = PathBuf::from(file);
        println!("cargo:rerun-if-changed={}", file.display());
        let bytes = fs::read(file).expect("读取发行密钥失败");
        assert_eq!(bytes.len(), 32, "发行密钥长度必须为 32 字节");
        fs::write(&output, bytes).unwrap();
    } else if env::var_os("S5_DISTRIBUTION").is_some() {
        panic!("分发构建必须提供 S5_PROFILE_KEY_FILE");
    } else if !output.exists() {
        let mut key = [0u8; 32];
        OsRng.fill_bytes(&mut key);
        fs::write(output, key).unwrap();
    }
}

// Win32 .res 使用 DWORD 对齐的 32 字节整数类型/名称头，首条为空资源。
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for word in [
        0xffff,
        kind,
        0xffff,
        id,
        0,
        0,
        if kind == 0 { 0 } else { 0x1030 },
        0,
        0,
        0,
        0,
        0,
    ] {
        out.extend(word.to_le_bytes());
    }
    out.extend(data);
    out.resize(out.len().next_multiple_of(4), 0);
}

fn icon_resources(ico: &[u8]) -> Vec<u8> {
    assert_eq!(&ico[..4], &[0, 0, 1, 0]);
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    let mut out = Vec::new();
    resource(&mut out, 0, 0, &[]);
    let mut group = ico[..6].to_vec();
    for (id, entry) in (1..=count).zip(ico[6..6 + 16 * usize::from(count)].as_chunks::<16>().0) {
        let len = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let offset = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        resource(&mut out, 3, id, &ico[offset..offset + len]);
        // GRPICONDIRENTRY 将文件偏移替换为 RT_ICON 的 WORD 资源 ID。
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut out, 14, 1, &group);
    out
}
