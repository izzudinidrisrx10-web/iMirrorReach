//! App-owned UI text. Device names, diagnostics JSON keys and driver errors stay intact.
use imirror_device::Language;
use std::cell::Cell;
thread_local! { static LANGUAGE:Cell<Language>=const { Cell::new(Language::English) }; }
pub fn set(language: Language) {
    LANGUAGE.set(language);
}
pub fn language() -> Language {
    LANGUAGE.get()
}
pub fn tr(english: &str) -> &str {
    if language() == Language::English {
        return english;
    }
    match english {
        "Starting advanced control. Keep the iPhone unlocked; see Diagnostics if this continues." => {
            "Đang khởi động điều khiển nâng cao. Giữ iPhone mở khóa; xem Chẩn đoán nếu chờ lâu."
        }
        "iMirrorReach is still starting or closing. Please wait a moment." => {
            "iMirrorReach đang mở hoặc đóng. Vui lòng đợi một chút."
        }
        "General" => "Chung",
        "Language" => "Ngôn ngữ",
        "Changes apply immediately and are saved automatically." => {
            "Áp dụng ngay và tự động lưu lựa chọn."
        }
        "iMirrorReach Settings" => "Cài đặt iMirrorReach",
        "Connection" => "Kết nối",
        "Control" => "Điều khiển",
        "Display" => "Hiển thị",
        "Advanced" => "Nâng cao",
        "Connection mode" => "Chế độ kết nối",
        "Automatic" => "Tự động",
        "Wireless" => "Không dây",
        "Device" => "Thiết bị",
        "Refresh" => "Làm mới",
        "Receiver name" => "Tên bộ nhận",
        "Enable Control" => "Bật điều khiển",
        "Input mode" => "Chế độ điều khiển",
        "Bluetooth Mouse" => "Chuột Bluetooth",
        "Advanced automation (WDA)" => "Điều khiển nâng cao (WDA)",
        "Pointer sensitivity" => "Độ nhạy chuột",
        "Release shortcut" => "Phím nhả điều khiển",
        "Status" => "Trạng thái",
        "Scaling" => "Tỷ lệ hiển thị",
        "Fit" => "Vừa khung",
        "Fill" => "Lấp đầy",
        "Show the entire iPhone screen." => "Hiển thị toàn bộ màn hình iPhone.",
        "One source pixel per screen pixel." => "Một pixel nguồn ứng với một pixel hiển thị.",
        "Fill the window; edges may be cropped." => "Lấp đầy cửa sổ; các mép có thể bị cắt.",
        "Rendering" => "Trình bày hình",
        "Synchronized display" => "Đồng bộ hiển thị",
        "Advanced features" => "Tính năng nâng cao",
        "Enable advanced features" => "Bật tính năng nâng cao",
        "Troubleshooting" => "Xử lý sự cố",
        "Diagnostics" => "Chẩn đoán",
        "Copy Diagnostics" => "Sao chép chẩn đoán",
        "Connect WDA" => "Kết nối WDA",
        "Requires a signed iPhone runner, Developer Mode and a local connection. Optional." => {
            "Cần runner đã ký trên iPhone, Developer Mode và kết nối cục bộ. Không bắt buộc."
        }
        "Done" => "Xong",
        "No iPhone detected" => "Chưa tìm thấy iPhone",
        "Connected" => "Đã kết nối",
        "Connecting…" => "Đang kết nối…",
        "Connection unavailable — open Settings" => "Lỗi kết nối — mở Cài đặt",
        "Not connected" => "Chưa kết nối",
        "Connect" => "Kết nối",
        "Disconnect" => "Ngắt kết nối",
        "Rotate" => "Xoay",
        "Home" => "Màn hình chính",
        "Settings" => "Cài đặt",
        "Fullscreen" => "Toàn màn hình",
        "Exit fullscreen" => "Thoát toàn màn hình",
        "More actions" => "Thao tác khác",
        "Control on" => "Đã bật điều khiển",
        "Control active" => "Đang điều khiển",
        "Control iPhone" => "Điều khiển iPhone",
        "Control active — Ctrl+Alt+Q to release" => "Đang điều khiển — Ctrl+Alt+Q để nhả",
        "Control iPhone — waiting for connection" => "Điều khiển iPhone — đang chờ kết nối",
        "Connect your iPhone" => "Kết nối iPhone của bạn",
        "Connect your iPhone by USB and unlock it" => "Cắm cáp USB và mở khóa iPhone",
        "Connect your iPhone by USB and unlock it.\nChoose Wireless in Settings to connect over Wi-Fi." => {
            "Cắm cáp USB và mở khóa iPhone.\nChọn Không dây trong Cài đặt để dùng Wi-Fi."
        }
        "On iPhone, open Screen Mirroring and choose this PC." => {
            "Mở Phản chiếu màn hình trên iPhone và chọn PC này."
        }
        "A connection operation is in progress" => "Đang thực hiện thao tác kết nối",
        "Control is off." => "Điều khiển đang tắt.",
        "Advanced control connected." => "Đã kết nối điều khiển nâng cao.",
        "Advanced control is not ready. Start the signed runner and local connection; see Diagnostics." => {
            "Chưa sẵn sàng. Khởi chạy runner đã ký và kết nối cục bộ; xem Chẩn đoán."
        }
        "Ready. Click the iPhone screen. Ctrl+Alt+Q releases control." => {
            "Sẵn sàng. Bấm vào hình iPhone để điều khiển; Ctrl+Alt+Q để nhả."
        }
        "Bluetooth control is unavailable on this adapter. See Diagnostics." => {
            "Adapter không hỗ trợ điều khiển Bluetooth. Xem Chẩn đoán."
        }
        "Turn on Windows Bluetooth." => "Hãy bật Bluetooth trên Windows.",
        "Pair this PC in iPhone Bluetooth settings. Enable AssistiveTouch." => {
            "Ghép đôi PC trong cài đặt Bluetooth iPhone và bật AssistiveTouch."
        }
        "Starting Bluetooth control. See Diagnostics if it does not start." => {
            "Đang bật điều khiển Bluetooth. Xem Chẩn đoán nếu không khởi động được."
        }
        "Mouse control is unavailable. Open Diagnostics for details; Ctrl+Alt+Q must be available before capture." => {
            "Không thể điều khiển chuột. Xem Chẩn đoán nâng cao; Ctrl+Alt+Q phải khả dụng trước khi thu nhận input."
        }
        "Bridge is active, so your mouse cannot control the iPhone. Press Ctrl+Alt+Q, or Release in Diagnostics, then click the iPhone screen again." => {
            "Bridge đang bật nên chuột không thể điều khiển iPhone. Nhấn Ctrl+Alt+Q hoặc Ngừng điều khiển trong Chẩn đoán nâng cao, rồi bấm lại vào hình iPhone."
        }
        "Could not save settings" => "Không lưu được cài đặt",
        "Could not copy diagnostics" => "Không sao chép được chẩn đoán",
        "iMirrorReach could not start" => "Không khởi động được iMirrorReach",
        "iMirrorReach Diagnostics" => "Chẩn đoán iMirrorReach",
        "Arm pad" => "Bật bàn điều khiển",
        "Arm bridge" => "Bật Bridge",
        "Release" => "Ngừng điều khiển",
        "Fine Left" => "Trái nhẹ",
        "Fine Up" => "Lên nhẹ",
        "Fine Down" => "Xuống nhẹ",
        "Fine Right" => "Phải nhẹ",
        "Coarse Left" => "Trái xa",
        "Coarse Up" => "Lên xa",
        "Coarse Down" => "Xuống xa",
        "Coarse Right" => "Phải xa",
        "Left Click" => "Bấm trái",
        "Pad armed. Watch the iPhone pointer. Ctrl+Alt+Q releases." => {
            "Đã bật bàn điều khiển. Quan sát con trỏ iPhone. Ctrl+Alt+Q để ngừng."
        }
        "Arm the pad to move and click, or arm the bridge for a local agent." => {
            "Bật bàn điều khiển để di chuyển và bấm, hoặc bật Bridge cho tác nhân cục bộ."
        }
        "To arm, connect Bluetooth and keep this window in front." => {
            "Để bật, hãy kết nối Bluetooth và giữ cửa sổ này ở phía trước."
        }
        "Mouse speed" => "Độ nhạy chuột",
        "Arm the pad to move and click. The bridge also needs the iPhone picture." => {
            "Bật bàn điều khiển để di chuyển và bấm. Bridge cần có hình iPhone."
        }
        "Ready to control the iPhone" => "Sẵn sàng điều khiển iPhone",
        "Bluetooth mouse not ready" => "Chuột Bluetooth chưa sẵn sàng",
        "Send control to" => "Thiết bị nhận",
        "Pointer pad" => "Bàn điều khiển con trỏ",
        "Inner arrows move a little. Outer arrows move farther." => {
            "Mũi tên trong di chuyển ít. Mũi tên ngoài di chuyển xa hơn."
        }
        "For your own mouse only. The pad uses fixed steps." => {
            "Chỉ dành cho chuột của bạn. Bàn điều khiển dùng bước cố định."
        }
        "Technical details" => "Chi tiết kỹ thuật",
        "The iPhone shows this name in Screen Mirroring." => {
            "iPhone hiển thị tên này trong Phản chiếu màn hình."
        }
        "Give the mouse back to Windows" => "Trả chuột lại cho Windows",
        "Bluetooth status, pointer pad and bridge." => {
            "Trạng thái Bluetooth, bàn điều khiển và Bridge."
        }
        "Paste the report where you ask for help." => "Dán báo cáo vào nơi bạn cần hỗ trợ.",
        "Layout test — no phone video" => "Kiểm tra bố cục — không có video iPhone",
        _ => english,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn languages_switch_without_translating_arbitrary_data() {
        set(Language::Vietnamese);
        assert_eq!(tr("Settings"), "Cài đặt");
        assert_eq!(tr("My iPhone"), "My iPhone");
        set(Language::English);
        assert_eq!(tr("Settings"), "Settings");
    }
}
