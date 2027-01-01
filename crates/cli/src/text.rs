// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
//! Wording shown to people.

use dm_engine::{EngineError, ErrorKind};
use dm_huggingface::RepoError;

pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} bayt");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
}

/// Minutes after midnight as `01:30`.
pub fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// What happened and what to do about it, followed by the technical detail.
pub fn explain(error: &EngineError) -> String {
    let message = match error.kind {
        ErrorKind::Network => "Bağlantı kurulamıyor. İnternetinizi kontrol edip yeniden deneyin.",
        ErrorKind::AccessDenied => "Site bu dosyaya izin vermiyor. Oturum açmak gerekebilir.",
        ErrorKind::LoginNeeded | ErrorKind::LoginRefused | ErrorKind::NotAdmitted => {
            "Bu dosya Hugging Face girişi istiyor. Komut satırı bunu desteklemiyor, Gigaraft penceresini kullanın."
        }
        ErrorKind::LinkExpired => "Bağlantının süresi doldu. Yeni bağlantı alın.",
        ErrorKind::NotFound => "Dosya sitede bulunamadı.",
        ErrorKind::RemoteChanged => "Sitedeki dosya değişmiş. Baştan indirilmesi gerekiyor.",
        ErrorKind::Server => "Sitenin sunucusu şu an yanıt veremiyor. Biraz sonra deneyin.",
        ErrorKind::Protocol => "Site beklenmeyen bir yanıt verdi.",
        ErrorKind::DiskFull => {
            "Diskte yer kalmadı. Yer açıp yeniden deneyin, indirilen kısım duruyor."
        }
        ErrorKind::Disk => "Dosya diske yazılamadı. Klasöre erişimi kontrol edin.",
        ErrorKind::HashMismatch => "Dosya bozuk indi, doğrulama kodu tutmuyor.",
        ErrorKind::InvalidInput => "Girilen bilgi geçerli değil.",
        ErrorKind::Internal => "Beklenmeyen bir sorun oluştu.",
    };
    format!("{message} ({error})")
}

pub fn explain_repo(error: &RepoError) -> String {
    match error {
        RepoError::InvalidLink => {
            "Bu bir Hugging Face deposu değil. Örnek: https://huggingface.co/sahip/ad".into()
        }
        RepoError::NotFoundOrPrivate => {
            "Depo bulunamadı ya da özel. Özel depolar henüz desteklenmiyor.".into()
        }
        RepoError::TooManyRequests => {
            "Hugging Face çok sık istek aldığını söylüyor. Birkaç dakika sonra deneyin.".into()
        }
        RepoError::Network(detail) => {
            format!("Hugging Face'e bağlanılamadı. İnternetinizi kontrol edin. ({detail})")
        }
        RepoError::Unexpected(detail) => {
            format!("Hugging Face beklenmeyen bir yanıt verdi. ({detail})")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_are_readable() {
        assert_eq!(size(0), "0 bayt");
        assert_eq!(size(1_500), "1,5 KB");
        assert_eq!(size(999_999), "1,0 MB");
        assert_eq!(size(639_446_688), "639,4 MB");
        assert_eq!(size(480_000_000_000), "480,0 GB");
    }
}
