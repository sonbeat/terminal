use eframe::egui::IconData;
use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::{FilterType, resize};
use image::{ExtendedColorType, RgbaImage};

fn source() -> RgbaImage {
    image::load_from_memory(include_bytes!("../../assets/terminal-1024.png")).expect("icon png").into_rgba8()
}

// Icon gốc nền đen, dấu nhắc trắng, con trỏ tím: màu trắng (mặc định) giữ nguyên bản gốc, màu khác thì tô cả hình,
// độ sáng điểm ảnh = độ phủ màu
fn tint(src: &RgbaImage, rgb: u32, size: u32) -> RgbaImage {
    let mut img = resize(src, size, size, FilterType::Lanczos3);
    if rgb == 0xffffff {
        return img;
    }
    let c = [(rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8];
    for p in img.pixels_mut() {
        let v = p[0].max(p[1]).max(p[2]) as u32;
        for k in 0..3 {
            p[k] = (c[k] as u32 * v / 255) as u8;
        }
    }
    img
}

pub fn window(rgb: u32) -> IconData {
    IconData { rgba: tint(&source(), rgb, 256).into_raw(), width: 256, height: 256 }
}

/// Ghi ~/.kick/icon-RRGGBB.ico và trỏ shortcut Desktop/Start/Taskbar vào đó
pub fn apply(rgb: u32) -> anyhow::Result<()> {
    let dir = kick::vault::dir();
    let path = dir.join(format!("icon-{rgb:06x}.ico"));
    write_ico(&path, rgb)?;
    for e in std::fs::read_dir(&dir)?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("icon-") && n.ends_with(".ico") && e.path() != path {
            std::fs::remove_file(e.path()).ok();
        }
    }
    shortcuts(&path)
}

fn write_ico(path: &std::path::Path, rgb: u32) -> anyhow::Result<()> {
    let src = source();
    let imgs: Vec<_> = [256, 48, 32, 16].into_iter().map(|s| (s, tint(&src, rgb, s))).collect();
    let frames = imgs.iter().map(|(s, i)| IcoFrame::as_png(i.as_raw(), *s, *s, ExtendedColorType::Rgba8)).collect::<Result<Vec<_>, _>>()?;
    Ok(IcoEncoder::new(std::fs::File::create(path)?).encode_images(&frames)?)
}

#[cfg(windows)]
fn shortcuts(ico: &std::path::Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    let ico = ico.display().to_string().replace('\'', "''");
    let script = format!(
        "$s=New-Object -ComObject WScript.Shell; foreach($d in [Environment]::GetFolderPath('Desktop'),[Environment]::GetFolderPath('Programs'),\"$env:APPDATA\\Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar\"){{$p=Join-Path $d 'KICK Terminal.lnk'; if(Test-Path $p){{$l=$s.CreateShortcut($p); $l.IconLocation='{ico},0'; $l.Save()}}}}"
    );
    std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", &script]).creation_flags(0x0800_0000).status()?;
    Ok(())
}

// ponytail: Linux chỉ đổi icon cửa sổ; cần thì ghi Icon= vào file .desktop
#[cfg(not(windows))]
fn shortcuts(_: &std::path::Path) -> anyhow::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn tint_ico() {
        let img = super::tint(&super::source(), 0x7c6dff, 64);
        let top = img.pixels().max_by_key(|p| p[0] as u32 + p[1] as u32 + p[2] as u32).unwrap();
        assert!(top[0].abs_diff(0x7c) < 6 && top[1].abs_diff(0x6d) < 6 && top[2] > 245, "{top:?}");
        let path = std::env::temp_dir().join("kick-icon-test.ico");
        super::write_ico(&path, 0xff8a3d).unwrap();
        assert_eq!(image::open(&path).unwrap().width(), 256);
        std::fs::remove_file(path).ok();
    }
}
