//! 图片附件的导出：wxgf 转 JPEG；本机原图残缺时用微信渲染缓存或缩略图兜底。
//!
//! 落盘角色：original 是解密后的原始载荷，file 是可直接看的成品，
//! partial 是只解出一部分的那一截，thumbnail 是缩略图，preview 是微信
//! 自己在聊天窗口渲染过的完整预览图。

use crate::mcp::outcome::ToolOutcome;
use crate::mcp::view::attach::{Role, Saved};
use crate::wcdb::attach::{cached_image, dat, wxgf};
use crate::wcdb::model::Attachment;
use std::path::{Path, PathBuf};

use super::decode_one;

/// 图片导出的结果：解密方案、落盘清单、给用户看的说明。
pub struct Exported {
    pub scheme: String,
    pub files: Vec<Saved>,
    pub note: String,
}

pub fn export(
    item: &Attachment,
    primary: &Path,
    decoded: dat::Decoded,
    account: &Path,
    folder: &Path,
) -> Result<Exported, ToolOutcome> {
    let mut out = Exported {
        scheme: decoded.scheme.label().to_string(),
        files: Vec::new(),
        note: item.note.clone(),
    };
    let id = item.message.local_id;
    let original = if decoded.kind == "wxgf" {
        Role::Original
    } else {
        Role::File
    };
    save(
        &mut out,
        folder,
        format!("{}.{}", id, decoded.ext),
        original,
        &decoded.kind,
        &decoded.data,
    )?;
    let thumb = thumbnail(item, primary, account);
    if decoded.kind != "wxgf" {
        if let Some(thumb) = thumb {
            save_thumb(&mut out, folder, id, &thumb)?;
        }
        return Ok(out);
    }
    let stem = file_stem(primary);
    match wxgf::to_jpeg(&decoded.data) {
        Ok(jpeg) if jpeg.intact => {
            save(
                &mut out,
                folder,
                format!("{}_full.jpg", id),
                Role::File,
                "image",
                &jpeg.data,
            )?;
            out.note.push_str(&format!(
                "原图是微信自研的 wxgf 容器，已用 ffmpeg 转成 {}x{} 的 JPEG（file）；original 是解密后的 wxgf 原始载荷。",
                jpeg.width, jpeg.height
            ));
            if let Some(thumb) = thumb {
                save_thumb(&mut out, folder, id, &thumb)?;
            }
        }
        Ok(jpeg) => {
            let fill = fill_image(item, account, id, &stem, thumb);
            export_partial(&mut out, folder, id, &jpeg, fill)?;
        }
        Err(err) => {
            let fill = fill_image(item, account, id, &stem, thumb);
            export_failed(&mut out, folder, id, &err, fill)?;
        }
    }
    Ok(out)
}

fn export_partial(
    out: &mut Exported,
    folder: &Path,
    id: i64,
    jpeg: &wxgf::Jpeg,
    fill: Option<Fill>,
) -> Result<(), ToolOutcome> {
    let dims = format!("{}x{}", jpeg.width, jpeg.height);
    if let Some(fill) = &fill {
        save_fill(out, folder, id, fill)?;
    }
    let role = if fill.is_some() {
        Role::Partial
    } else {
        Role::File
    };
    save(
        out,
        folder,
        format!("{}_partial.jpg", id),
        role,
        "image",
        &jpeg.data,
    )?;
    out.note.push_str(&match &fill {
        Some(fill) => format!(
            "本机的 wxgf 原图只有一部分能解出来（{}，其余是绿底），file 用的是{}；partial 是那一截原图，original 是 wxgf 原始载荷。",
            dims,
            fill.describe()
        ),
        None => format!(
            "本机的 wxgf 原图只解出一部分（{}，其余是绿底），本地也没有缩略图。",
            dims
        ),
    });
    Ok(())
}

fn export_failed(
    out: &mut Exported,
    folder: &Path,
    id: i64,
    err: &str,
    fill: Option<Fill>,
) -> Result<(), ToolOutcome> {
    match &fill {
        Some(fill) => {
            save_fill(out, folder, id, fill)?;
            out.note.push_str(&format!(
                "原图是微信自研的 wxgf 容器（HEIF 类，常见看图软件打不开），ffmpeg 转不出来（{}）；file 给的是{}，original 是解密后的原始载荷。",
                err,
                fill.describe()
            ));
        }
        None => out.note.push_str(&format!(
            "原图是微信自研的 wxgf 容器（不是 JPEG/PNG），ffmpeg 转不出来（{}），本地也没有可替代的缩略图。",
            err
        )),
    }
    Ok(())
}

/// 本机原图残缺时的兜底图：优先微信渲染缓存的完整预览，其次本地缩略图。
enum Fill {
    Preview(dat::Decoded),
    Thumb(dat::Decoded),
}

impl Fill {
    fn decoded(&self) -> &dat::Decoded {
        match self {
            Fill::Preview(decoded) | Fill::Thumb(decoded) => decoded,
        }
    }

    fn role(&self) -> Role {
        match self {
            Fill::Preview(_) => Role::Preview,
            Fill::Thumb(_) => Role::Thumbnail,
        }
    }

    fn tag(&self) -> &'static str {
        match self {
            Fill::Preview(_) => "preview",
            Fill::Thumb(_) => "thumb",
        }
    }

    fn describe(&self) -> &'static str {
        match self {
            Fill::Preview(_) => "微信缓存里渲染的完整预览图",
            Fill::Thumb(_) => "标准 JPEG 缩略图",
        }
    }
}

fn fill_image(
    item: &Attachment,
    account: &Path,
    id: i64,
    stem: &str,
    thumb: Option<dat::Decoded>,
) -> Option<Fill> {
    cached_image(account, &item.message.chat_id, id, stem)
        .map(Fill::Preview)
        .or_else(|| thumb.map(Fill::Thumb))
}

fn save_fill(out: &mut Exported, folder: &Path, id: i64, fill: &Fill) -> Result<(), ToolOutcome> {
    let decoded = fill.decoded();
    save(
        out,
        folder,
        format!("{}_{}.{}", id, fill.tag(), decoded.ext),
        fill.role(),
        &decoded.kind,
        &decoded.data,
    )
}

fn thumbnail(item: &Attachment, primary: &Path, account: &Path) -> Option<dat::Decoded> {
    item.thumb
        .clone()
        .filter(|path| path != primary)
        .and_then(|path| decode_one(&path, account).ok())
        .filter(|thumb| thumb.kind == "image")
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn save_thumb(
    out: &mut Exported,
    folder: &Path,
    id: i64,
    thumb: &dat::Decoded,
) -> Result<(), ToolOutcome> {
    save(
        out,
        folder,
        format!("{}_thumb.{}", id, thumb.ext),
        Role::Thumbnail,
        &thumb.kind,
        &thumb.data,
    )
}

fn save(
    out: &mut Exported,
    folder: &Path,
    name: String,
    role: Role,
    format: &str,
    data: &[u8],
) -> Result<(), ToolOutcome> {
    let path = write(folder, &name, data)?;
    out.files.push(Saved::new(role, path, format, data.len()));
    Ok(())
}

fn write(folder: &Path, name: &str, data: &[u8]) -> Result<PathBuf, ToolOutcome> {
    std::fs::create_dir_all(folder).map_err(|err| {
        ToolOutcome::fail(
            "ATTACHMENT_SAVE_FAILED",
            format!("创建目录失败 {}：{}", folder.display(), err),
        )
    })?;
    let path = folder.join(name);
    std::fs::write(&path, data).map_err(|err| {
        ToolOutcome::fail(
            "ATTACHMENT_SAVE_FAILED",
            format!("写文件失败 {}：{}", path.display(), err),
        )
    })?;
    Ok(path)
}
